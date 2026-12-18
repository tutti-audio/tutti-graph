//! The dispatcher: hands a schedule's tasks to the threads of a block, a stage at a time.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::idle::{Idle, Role, SpinBudget, Wait};
use crate::schedule::{Schedule, TaskId};
use crate::sync::{AtomicBool, AtomicU32, Exclusive, Ordering, Padded};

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

/// Two counters and a flag. A task is taken by a compare-exchange on `next` only once its stage is
/// open, so no thread holds a task it cannot start. Eager and without work stealing.
#[derive(Debug, Default)]
pub(crate) struct Dispatch {
    /// The position of the next task to take.
    next: Padded<AtomicU32>,
    /// The number of tasks that have finished.
    finished: Padded<AtomicU32>,
    /// A task panicked: every thread leaves.
    aborted: AtomicBool,
}

impl Dispatch {
    /// Starts a block: both counters at 0. Called while no thread is inside a block.
    pub(crate) fn begin(&self) {
        self.next.0.store(0, Ordering::Relaxed);
        self.finished.0.store(0, Ordering::Relaxed);
        self.aborted.store(false, Ordering::Relaxed);
    }

    /// Takes and runs tasks until every task is taken, the block aborts, or (for a worker) the
    /// idle budget is spent at a stage boundary.
    pub(crate) fn work(
        &self,
        role: Role,
        schedule: &Schedule,
        budget: &SpinBudget,
        panics: &PanicSlot,
        run: impl Fn(TaskId),
    ) {
        let len = schedule.len();
        let mut idle = Idle::new(role, budget, self.finished.0.load(Ordering::Relaxed));
        loop {
            if self.aborted.load(Ordering::Acquire) {
                return;
            }
            let next = self.next.0.load(Ordering::Relaxed);
            if next as usize >= len {
                return;
            }
            // `Acquire` pairs with the `Release` of every finished task: once the count has
            // reached the stage's start, every earlier task's writes happen before this read.
            let finished = self.finished.0.load(Ordering::Acquire);
            if finished < schedule.stage_start_of(next) {
                match idle.wait(finished) {
                    Wait::Stay => continue,
                    Wait::Leave => return,
                }
            }
            if self
                .next
                .0
                .compare_exchange_weak(next, next + 1, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
            {
                continue;
            }
            idle.reset(finished);
            match catch_unwind(AssertUnwindSafe(|| run(schedule.task(next)))) {
                Ok(()) => {
                    self.finished.0.fetch_add(1, Ordering::Release);
                }
                Err(payload) => {
                    panics.store(payload);
                    self.aborted.store(true, Ordering::Release);
                    return;
                }
            }
        }
    }
}

#[cfg(all(test, loom))]
mod loom_tests {
    use std::sync::atomic::{AtomicBool as StdBool, Ordering as StdOrdering};

    use std::time::Duration;

    use loom::sync::Arc;

    use super::*;
    use crate::testing::StepClock;

    /// A worker whose budget is spent at a stage boundary returns from `work` while tasks remain
    /// untaken, and the caller then runs the rest: each task runs once. The model reaches the
    /// leave, which the final assertion needs. The budget is zero steps, so a worker leaves on
    /// its first empty wait: loom switches threads at every spin, so with a budget of a step or
    /// more the caller finishes its task between the waits and the leave is out of reach at three
    /// preemptions. The clock reads at every wait under loom, and is fresh in each execution.
    #[test]
    fn a_worker_whose_budget_is_spent_at_a_stage_boundary_leaves_and_the_caller_finishes_the_block()
    {
        static LEFT_EARLY: StdBool = StdBool::new(false);
        loom::model(|| {
            let dispatch = Arc::new(Dispatch::default());
            let schedule = Arc::new(
                Schedule::new([vec![TaskId::new(0), TaskId::new(1)], vec![TaskId::new(2)]])
                    .unwrap(),
            );
            let budget = Arc::new(
                SpinBudget::new(StepClock::new(Duration::from_micros(1)))
                    .worker_leave_after(Duration::ZERO),
            );
            let panics = Arc::new(PanicSlot::default());
            let runs: Arc<Vec<AtomicU32>> = Arc::new((0..3).map(|_| AtomicU32::new(0)).collect());
            dispatch.begin();
            let worker = {
                let (dispatch, schedule, budget, panics, runs) = (
                    Arc::clone(&dispatch),
                    Arc::clone(&schedule),
                    Arc::clone(&budget),
                    Arc::clone(&panics),
                    Arc::clone(&runs),
                );
                loom::thread::spawn(move || {
                    dispatch.work(Role::Worker, &schedule, &budget, &panics, |task| {
                        runs[task.get() as usize].fetch_add(1, Ordering::Relaxed);
                    });
                    // Tasks still untaken when `work` returned: the worker left at the boundary.
                    (dispatch.next.0.load(Ordering::Relaxed) as usize) < schedule.len()
                })
            };
            dispatch.work(Role::Caller, &schedule, &budget, &panics, |task| {
                runs[task.get() as usize].fetch_add(1, Ordering::Relaxed);
            });
            if worker.join().unwrap() {
                LEFT_EARLY.store(true, StdOrdering::Relaxed);
            }
            for count in runs.iter() {
                assert_eq!(count.load(Ordering::Relaxed), 1);
            }
            assert!(panics.take().is_none());
        });
        assert!(
            LEFT_EARLY.load(StdOrdering::Relaxed),
            "no execution had the worker leave at the stage boundary"
        );
    }
}
