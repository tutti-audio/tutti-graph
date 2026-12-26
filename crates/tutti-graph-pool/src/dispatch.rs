//! The dispatcher: hands a schedule's tasks to the threads of a block as their predecessors finish.

// Every task has a counter of the predecessors that have not finished. The thread whose decrement
// brings it to zero owns the task: it stores the predecessor count back (no other decrement can
// arrive in this block) and either continues with the task or queues it. After a task, a thread
// continues with the ready successor of highest priority and pushes the other ready ones to the
// ready queue, a bounded multi-producer multi-consumer FIFO allocated with the schedule and with
// room for at least as many items as it has tasks, so a push is never refused. A counter of the
// tasks not yet finished ends the block at zero. The dispatch is eager and has no work stealing, so
// it is a greedy list schedule on however many threads join.
//
// Unsafe code besides the cells: a worker counted inside a block dereferences the caller's job on
// the caller's stack, and the caller does not clear the job or return until no worker is counted
// inside (`pool.rs`). The panic slot is a cell that the first thread to panic writes and the caller
// reads after the latch, with no lock; a payload that loses the claim is forgotten, never freed on
// a pool thread.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::idle::{Role, SpinBudget, SpinStep, SpinWait};
use crate::schedule::{BlockCounters, Schedule, TaskIndex};
use crate::sync::{AtomicBool, Exclusive, Ordering, ThreadSlot};

type Payload = Box<dyn Any + Send>;

/// The first panic of a block, kept for the caller to resume.
///
/// The first thread to panic claims the slot with one atomic swap and writes its payload; no
/// thread locks, and none frees a payload. A thread that panics after the claim forgets its
/// payload: dropping it would run the payload's destructor on that thread, and the audio side
/// frees nothing (SPEC R34). The slot is reached only through the block's own ordering: the winner
/// writes before it leaves the block, and the caller reads after the latch has seen every worker
/// leave.
#[derive(Debug)]
pub(crate) struct PanicSlot {
    claimed: AtomicBool,
    payload: Exclusive<Option<Payload>>,
}

impl Default for PanicSlot {
    fn default() -> Self {
        Self {
            claimed: AtomicBool::new(false),
            payload: Exclusive::new(None),
        }
    }
}

impl PanicSlot {
    /// Keeps `payload` if no earlier panic of the block is kept; otherwise forgets it.
    fn store(&self, payload: Payload) {
        if self.claimed.swap(true, Ordering::AcqRel) {
            // Not freed here: this may be the audio thread, and a payload may own anything.
            std::mem::forget(payload);
            return;
        }
        // SAFETY: the swap above succeeds once per block, so this is the only write. The caller
        // reads only after the latch, which comes after this thread's leave of the block.
        unsafe { self.payload.with_mut(|slot| *slot = Some(payload)) };
    }

    /// The kept panic, if any, and the slot open for the next block. Called by the caller after
    /// the latch, when no worker is inside the block.
    pub(crate) fn take(&self) -> Option<Payload> {
        // SAFETY: the latch has seen every worker leave (`Acquire` of their `Release` leave), and
        // the caller's own tasks are done, so no thread writes the slot now or until the next block.
        let payload = unsafe { self.payload.with_mut(Option::take) };
        self.claimed.store(false, Ordering::Release);
        payload
    }
}

/// One thread of a block: its participant number, its role, and, for a worker, its own slot.
pub(crate) struct Worker<'a> {
    pub(crate) participant: usize,
    pub(crate) role: Role,
    /// The worker's own slot, which it sleeps on; the caller has none.
    pub(crate) slot: Option<&'a ThreadSlot>,
}

/// What every thread of a block shares: the pool's slots, whom a push wakes, the schedule, the idle
/// budget and the slot for the first panic.
pub(crate) struct BlockShared<'a> {
    pub(crate) threads: &'a [ThreadSlot],
    pub(crate) schedule: &'a Schedule,
    pub(crate) budget: &'a SpinBudget,
    pub(crate) panics: &'a PanicSlot,
}

/// The flag of a block that a task panicked, and the loop every thread of the block runs.
///
/// A task becomes ready when the last of its predecessors finishes: that thread owns it, and
/// either continues with it or queues it. Eager and without work stealing: a thread that finds the
/// queue empty spins, and a worker whose budget is spent sleeps until a push wakes it.
#[derive(Debug, Default)]
pub(crate) struct Dispatch {
    /// A task panicked: every thread leaves.
    aborted: AtomicBool,
}

impl Dispatch {
    /// Starts a block: the flag is down. Called while no thread is inside a block.
    pub(crate) fn begin(&self) {
        self.aborted.store(false, Ordering::Relaxed);
    }

    /// Whether a task of the block panicked.
    pub(crate) fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::Acquire)
    }

    /// Takes and runs tasks until every task of the block has finished or the block aborts. A
    /// worker that spends its idle budget sleeps on its slot. `enter` is called once, with the
    /// worker's participant number, when the thread starts on the block, and the task runner it
    /// returns is used for every task the thread runs and dropped when the thread leaves the block.
    pub(crate) fn execute_tasks<W: FnMut(TaskIndex)>(
        &self,
        worker: &Worker<'_>,
        block: &BlockShared<'_>,
        enter: impl FnOnce(usize) -> W,
    ) {
        // A panic of `enter` is a task's panic: kept, and the block aborts.
        let mut run_task = match catch_unwind(AssertUnwindSafe(|| enter(worker.participant))) {
            Ok(run_task) => run_task,
            Err(payload) => {
                self.abort(block.panics, payload);
                return;
            }
        };
        let counters = block.schedule.counters();
        let mut spin_wait = SpinWait::new(
            worker.role,
            block.budget,
            counters.unfinished_tasks().load(Ordering::Relaxed),
        );
        // The task this thread continues with: the ready successor of the one it finished.
        let mut continuing = None;
        while let Some(task) = self.next_task(worker, counters, &mut spin_wait, continuing.take()) {
            spin_wait.reset(0);
            let finished = catch_unwind(AssertUnwindSafe(|| {
                run_task(TaskIndex::new(task));
                finish_and_release_successors(block.schedule, block.threads, task)
            }));
            match finished {
                Ok(successor) => continuing = successor,
                Err(payload) => {
                    self.abort(block.panics, payload);
                    return;
                }
            }
        }
    }

    /// Keeps the first panic of the block and makes every thread leave.
    fn abort(&self, panics: &PanicSlot, payload: Payload) {
        panics.store(payload);
        self.aborted.store(true, Ordering::Release);
    }

    /// The task the thread runs next: `continuing`, else one from the queue; when there is none it
    /// spins, and a worker whose budget is spent sleeps. `None` when the block is done or aborted.
    fn next_task(
        &self,
        worker: &Worker<'_>,
        counters: &BlockCounters,
        spin_wait: &mut SpinWait,
        mut continuing: Option<u32>,
    ) -> Option<u32> {
        loop {
            if self.is_aborted() {
                return None;
            }
            if let Some(task) = continuing.take().or_else(|| counters.queue().pop()) {
                return Some(task);
            }
            // `Acquire` pairs with the `AcqRel` decrement of every finished task:
            // at 0, every task's writes happen before this read.
            let remaining = counters.unfinished_tasks().load(Ordering::Acquire);
            if remaining == 0 {
                return None;
            }
            if spin_wait.spin(remaining) == SpinStep::Park {
                if let Some(slot) = worker.slot {
                    slot.sleep(|| {
                        counters.queue().has_items()
                            || counters.unfinished_tasks().load(Ordering::Relaxed) == 0
                            || self.is_aborted()
                    });
                }
                spin_wait.reset(remaining);
            }
        }
    }
}

/// The ready successor of highest priority a finished task has found so far.
struct HighestPriority {
    task: Option<u32>,
}

impl HighestPriority {
    /// Offers the ready `task`: it becomes the highest when its priority is above the current one's
    /// (the first of equals stays). Returns the task that is not the highest, for the caller to
    /// queue.
    fn offer(&mut self, schedule: &Schedule, task: u32) -> Option<u32> {
        match self.task {
            None => {
                self.task = Some(task);
                None
            }
            Some(current) if schedule.priority_of(task) > schedule.priority_of(current) => {
                self.task = Some(task);
                Some(current)
            }
            Some(_) => Some(task),
        }
    }
}

/// Counts `task`'s successors down after it ran; returns the ready one of highest priority (the
/// first of equals) for the caller to continue with and queues the other ready ones. Then counts
/// the task finished.
fn finish_and_release_successors(
    schedule: &Schedule,
    threads: &[ThreadSlot],
    task: u32,
) -> Option<u32> {
    let counters = schedule.counters();
    let mut highest = HighestPriority { task: None };
    let mut queued = 0usize;
    for &successor in schedule.successor_slice(task) {
        // `AcqRel`: releases this task's writes to the thread that takes the successor, and
        // acquires those of the predecessors that decremented before.
        let Some(pending) = counters.unmet_predecessors(successor) else {
            continue;
        };
        if pending.fetch_sub(1, Ordering::AcqRel) != 1 {
            continue;
        }
        // This thread owns the successor, and no other decrement of it can arrive this block.
        pending.store(schedule.predecessor_count_of(successor), Ordering::Relaxed);
        if let Some(ready) = highest.offer(schedule, successor) {
            assert!(
                counters.queue().push(ready).is_ok(),
                "a push is never refused"
            );
            queued += 1;
        }
    }
    // A queued task is waited for by at most one sleeper each.
    ThreadSlot::wake(threads, queued);
    counters.unfinished_tasks().fetch_sub(1, Ordering::AcqRel);
    highest.task
}

#[cfg(all(test, loom))]
mod loom_tests {
    use std::time::Duration;

    use loom::sync::Arc;

    use super::*;
    use crate::schedule::ScheduledTask;
    use crate::sync::AtomicU32;
    use crate::testing::StepClock;

    /// What a model checks about each task: it reads each predecessor's cell (a relaxed cell, so
    /// only the counter protocol orders the write before the read), asserts it is 1, and writes its
    /// own.
    struct Cells {
        written: Vec<AtomicU32>,
        times_run: Vec<AtomicU32>,
        predecessors: Vec<Vec<usize>>,
    }

    impl Cells {
        fn new(predecessors: Vec<Vec<usize>>) -> Self {
            let tasks = predecessors.len();
            Self {
                written: (0..tasks).map(|_| AtomicU32::new(0)).collect(),
                times_run: (0..tasks).map(|_| AtomicU32::new(0)).collect(),
                predecessors,
            }
        }

        fn run_task(&self, task: TaskIndex) {
            let me = task.get() as usize;
            for &predecessor in &self.predecessors[me] {
                assert_eq!(
                    self.written[predecessor].load(Ordering::Relaxed),
                    1,
                    "task {me} saw no write of its predecessor {predecessor}"
                );
            }
            self.times_run[me].fetch_add(1, Ordering::Relaxed);
            self.written[me].store(1, Ordering::Relaxed);
        }
    }

    /// Two threads run the block of `successors` through `work`, then the model checks the
    /// protocol: every task ran once and saw its predecessors' writes, `unfinished_tasks` is 0,
    /// every counter is back at `predecessor_counts`, and the queue is empty.
    fn model_two_threads(successors: &'static [&'static [u32]]) {
        let mut builder = loom::model::Builder::new();
        builder.preemption_bound = Some(3);
        builder.check(|| {
            let mut predecessors = vec![Vec::new(); successors.len()];
            for (task, targets) in successors.iter().enumerate() {
                for &target in *targets {
                    predecessors[target as usize].push(task);
                }
            }
            let schedule = Arc::new(
                Schedule::from_successors(successors.iter().map(|targets| {
                    ScheduledTask {
                        priority: 0,
                        successors: targets
                            .iter()
                            .map(|&t| TaskIndex::new(t))
                            .collect::<Vec<_>>(),
                    }
                }))
                .unwrap(),
            );
            let cells = Arc::new(Cells::new(predecessors));
            let dispatch = Arc::new(Dispatch::default());
            let budget = Arc::new(SpinBudget::new(StepClock::new(Duration::from_micros(1))));
            let panics = Arc::new(PanicSlot::default());
            schedule.counters().acquire();
            dispatch.begin();
            schedule.counters().reset(&schedule);
            let other = {
                let (schedule, cells, dispatch, budget, panics) = (
                    Arc::clone(&schedule),
                    Arc::clone(&cells),
                    Arc::clone(&dispatch),
                    Arc::clone(&budget),
                    Arc::clone(&panics),
                );
                loom::thread::spawn(move || {
                    dispatch.execute_tasks(
                        &Worker {
                            participant: 1,
                            role: Role::Caller,
                            slot: None,
                        },
                        &BlockShared {
                            threads: &[],
                            schedule: &schedule,
                            budget: &budget,
                            panics: &panics,
                        },
                        |_| |task| cells.run_task(task),
                    );
                })
            };
            dispatch.execute_tasks(
                &Worker {
                    participant: 0,
                    role: Role::Caller,
                    slot: None,
                },
                &BlockShared {
                    threads: &[],
                    schedule: &schedule,
                    budget: &budget,
                    panics: &panics,
                },
                |_| |task| cells.run_task(task),
            );
            other.join().unwrap();
            for count in &cells.times_run {
                assert_eq!(count.load(Ordering::Relaxed), 1);
            }
            let counters = schedule.counters();
            assert_eq!(counters.unfinished_tasks().load(Ordering::Relaxed), 0);
            for task in 0..schedule.len() as u32 {
                assert_eq!(
                    counters
                        .unmet_predecessors(task)
                        .map(|pending| pending.load(Ordering::Relaxed)),
                    Some(schedule.predecessor_count_of(task)),
                    "the counter of task {task} is not back at predecessor_counts"
                );
            }
            assert!(counters.queue().pop().is_none());
            assert!(!dispatch.is_aborted());
            assert!(panics.take().is_none());
            counters.release(&schedule, false);
        });
    }

    /// A diamond: the two middle tasks can run on two threads and decrement the last task's
    /// counter concurrently. Exactly one brings it to 0 and owns it, and that one sees both
    /// writes. With the decrement `Relaxed` the owner can miss the other's write and the model
    /// fails.
    #[test]
    fn a_diamond_has_one_owner_of_its_join_who_sees_both_writes_and_the_counters_reset() {
        model_two_threads(&[&[1, 2], &[3], &[3], &[]]);
    }

    /// Two roots on two threads fan in to one task, and a last task follows it: both roots
    /// decrement concurrently, one owns the join, and the counter it resets is the one the next
    /// block starts from.
    #[test]
    fn a_fan_in_has_one_owner_who_sees_both_roots_writes_and_the_counters_reset() {
        model_two_threads(&[&[2], &[2], &[3], &[]]);
    }
}
