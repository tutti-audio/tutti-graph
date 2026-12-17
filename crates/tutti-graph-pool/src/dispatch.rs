//! The dispatcher: hands a schedule's tasks to the threads of a block, a stage at a time.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::idle::{Idle, Role, SpinBudget, Wait};
use crate::schedule::{Schedule, TaskId};
use crate::sync::{AtomicBool, AtomicU32, Mutex, Ordering, Padded, lock};

/// The first panic of a block, kept for the caller to resume.
#[derive(Debug, Default)]
pub(crate) struct PanicSlot(Mutex<Option<Box<dyn Any + Send>>>);

impl PanicSlot {
    /// Keeps `payload` unless an earlier panic is kept; a later one is dropped here.
    fn store(&self, payload: Box<dyn Any + Send>) {
        let mut slot = lock(&self.0);
        if slot.is_none() {
            *slot = Some(payload);
            return;
        }
        drop(slot);
        drop(payload);
    }

    /// The kept panic, if any.
    pub(crate) fn take(&self) -> Option<Box<dyn Any + Send>> {
        lock(&self.0).take()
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
