//! The dispatcher: hands a schedule's tasks to the threads of a block as their predecessors finish.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::idle::{Role, SpinBudget, SpinStep, SpinWait};
use crate::schedule::{Schedule, TaskIndex};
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
    pub(crate) fn aborted(&self) -> bool {
        self.aborted.load(Ordering::Acquire)
    }

    /// Takes and runs tasks until every task of the block has finished or the block aborts. A
    /// worker (`slot` is its own) that spends its idle budget sleeps; `threads` are the pool's
    /// slots, whom a push wakes. `enter` is called once, with `participant`, when the thread
    /// starts on the block, and the task runner it returns is used for every task the thread runs
    /// and dropped when the thread leaves the block.
    pub(crate) fn work<W: FnMut(TaskIndex)>(
        &self,
        participant: usize,
        role: Role,
        slot: Option<&ThreadSlot>,
        threads: &[ThreadSlot],
        schedule: &Schedule,
        budget: &SpinBudget,
        panics: &PanicSlot,
        enter: impl FnOnce(usize) -> W,
    ) {
        // A panic of `enter` is a task's panic: kept, and the block aborts.
        let mut run = match catch_unwind(AssertUnwindSafe(|| enter(participant))) {
            Ok(run) => run,
            Err(payload) => {
                panics.store(payload);
                self.aborted.store(true, Ordering::Release);
                return;
            }
        };
        let live = schedule.live();
        let mut spin_wait = SpinWait::new(role, budget, live.remaining().load(Ordering::Relaxed));
        // The task this thread continues with: the ready successor of the one it finished.
        let mut next = None;
        loop {
            if self.aborted() {
                return;
            }
            let task = match next.take() {
                Some(task) => task,
                None => match live.queue().pop() {
                    Some(task) => task,
                    None => {
                        // `Acquire` pairs with the `AcqRel` decrement of every finished task:
                        // at 0, every task's writes happen before this read.
                        let remaining = live.remaining().load(Ordering::Acquire);
                        if remaining == 0 {
                            return;
                        }
                        if spin_wait.spin(remaining) == SpinStep::Park {
                            if let Some(slot) = slot {
                                slot.sleep(|| {
                                    live.queue().has_items()
                                        || live.remaining().load(Ordering::Relaxed) == 0
                                        || self.aborted()
                                });
                            }
                            spin_wait.reset(remaining);
                        }
                        continue;
                    }
                },
            };
            spin_wait.reset(0);
            let step = catch_unwind(AssertUnwindSafe(|| {
                run(TaskIndex::new(task));
                finish_task(schedule, threads, task)
            }));
            match step {
                Ok(successor) => next = successor,
                Err(payload) => {
                    panics.store(payload);
                    self.aborted.store(true, Ordering::Release);
                    return;
                }
            }
        }
    }
}

/// Counts `task`'s successors down after it ran; returns the ready one of highest priority (the
/// first of equals) for the caller to continue with and queues the other ready ones. Then counts
/// the task finished.
fn finish_task(schedule: &Schedule, threads: &[ThreadSlot], task: u32) -> Option<u32> {
    let live = schedule.live();
    let mut best: Option<u32> = None;
    let mut queued = 0usize;
    for &successor in schedule.successor_slice(task) {
        // `AcqRel`: releases this task's writes to the thread that takes the successor, and
        // acquires those of the predecessors that decremented before.
        let Some(pending) = live.pending(successor) else {
            continue;
        };
        if pending.fetch_sub(1, Ordering::AcqRel) != 1 {
            continue;
        }
        // This thread owns the successor, and no other decrement of it can arrive this block.
        pending.store(schedule.predecessor_count_of(successor), Ordering::Relaxed);
        let ready = match best {
            Some(current) if schedule.priority_of(successor) > schedule.priority_of(current) => {
                best = Some(successor);
                current
            }
            Some(_) => successor,
            None => {
                best = Some(successor);
                continue;
            }
        };
        assert!(live.queue().push(ready).is_ok(), "a push is never refused");
        queued += 1;
    }
    // A queued task is waited for by at most one sleeper each.
    ThreadSlot::wake(threads, queued);
    live.remaining().fetch_sub(1, Ordering::AcqRel);
    best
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
        runs: Vec<AtomicU32>,
        preds: Vec<Vec<usize>>,
    }

    impl Cells {
        fn new(preds: Vec<Vec<usize>>) -> Self {
            let tasks = preds.len();
            Self {
                written: (0..tasks).map(|_| AtomicU32::new(0)).collect(),
                runs: (0..tasks).map(|_| AtomicU32::new(0)).collect(),
                preds,
            }
        }

        fn run(&self, task: TaskIndex) {
            let me = task.get() as usize;
            for &pred in &self.preds[me] {
                assert_eq!(
                    self.written[pred].load(Ordering::Relaxed),
                    1,
                    "task {me} saw no write of its predecessor {pred}"
                );
            }
            self.runs[me].fetch_add(1, Ordering::Relaxed);
            self.written[me].store(1, Ordering::Relaxed);
        }
    }

    /// Two threads run the block of `successors` through `work`, then the model checks the
    /// protocol: every task ran once and saw its predecessors' writes, `remaining` is 0, every
    /// counter is back at `predecessor_counts`, and the queue is empty.
    fn model_two_threads(successors: &'static [&'static [u32]]) {
        let mut builder = loom::model::Builder::new();
        builder.preemption_bound = Some(3);
        builder.check(|| {
            let mut preds = vec![Vec::new(); successors.len()];
            for (task, targets) in successors.iter().enumerate() {
                for &target in *targets {
                    preds[target as usize].push(task);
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
            let cells = Arc::new(Cells::new(preds));
            let dispatch = Arc::new(Dispatch::default());
            let budget = Arc::new(SpinBudget::new(StepClock::new(Duration::from_micros(1))));
            let panics = Arc::new(PanicSlot::default());
            schedule.live().claim();
            dispatch.begin();
            schedule.live().begin(&schedule);
            let other = {
                let (schedule, cells, dispatch, budget, panics) = (
                    Arc::clone(&schedule),
                    Arc::clone(&cells),
                    Arc::clone(&dispatch),
                    Arc::clone(&budget),
                    Arc::clone(&panics),
                );
                loom::thread::spawn(move || {
                    dispatch.work(
                        1,
                        Role::Caller,
                        None,
                        &[],
                        &schedule,
                        &budget,
                        &panics,
                        |_| |task| cells.run(task),
                    );
                })
            };
            dispatch.work(
                0,
                Role::Caller,
                None,
                &[],
                &schedule,
                &budget,
                &panics,
                |_| |task| cells.run(task),
            );
            other.join().unwrap();
            for runs in &cells.runs {
                assert_eq!(runs.load(Ordering::Relaxed), 1);
            }
            let live = schedule.live();
            assert_eq!(live.remaining().load(Ordering::Relaxed), 0);
            for task in 0..schedule.len() as u32 {
                assert_eq!(
                    live.pending(task)
                        .map(|pending| pending.load(Ordering::Relaxed)),
                    Some(schedule.predecessor_count_of(task)),
                    "the counter of task {task} is not back at predecessor_counts"
                );
            }
            assert!(live.queue().pop().is_none());
            assert!(!dispatch.aborted());
            assert!(panics.take().is_none());
            live.finish(&schedule, false);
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
