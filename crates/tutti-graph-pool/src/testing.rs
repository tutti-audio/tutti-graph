//! Helpers for testing code that builds a pool: a clock that steps a fixed time at each read, and
//! a schedule of stages.

use std::sync::Arc;
// std's atomic, not the crate's `sync` one: under `--cfg loom` a model creates the clock inside its
// closure, so its state is fresh per execution, and the step is not a scheduling point that loom
// would explore.
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::{Clock, Schedule, ScheduledTask, SpinBudget, TaskIndex};

/// A [`Clock`] that advances by a fixed step at every read: the first `now` returns zero, the
/// second one step, and so on, whichever thread reads. A clone shares the count, so a test keeps
/// one to read [`reads`](Self::reads) after the budget took the other.
///
/// Time passes only when a thread reads the clock, so a [`SpinBudget`] on it is a count of clock
/// reads: a duration of `n` steps is spent at the read `n` after the first one a thread made, if
/// it is the only reader.
#[derive(Clone, Debug)]
pub struct StepClock {
    reads: Arc<AtomicU64>,
    step: Duration,
}

impl StepClock {
    /// A clock that steps by `step` at each read.
    #[must_use]
    pub fn new(step: Duration) -> Self {
        Self {
            reads: Arc::new(AtomicU64::new(0)),
            step,
        }
    }

    /// How many times the clock has been read, by every clone.
    #[must_use]
    pub fn reads(&self) -> u64 {
        self.reads.load(Ordering::Relaxed)
    }
}

impl Clock for StepClock {
    fn now(&self) -> Duration {
        let read = self.reads.fetch_add(1, Ordering::Relaxed);
        self.step * u32::try_from(read).unwrap_or(u32::MAX)
    }
}

/// A [`SpinBudget`] with the default times on a [`StepClock`] of one microsecond: the caller
/// yields at its 250th clock read after the first and a worker leaves at its 15th.
#[must_use]
pub fn step_budget() -> SpinBudget {
    SpinBudget::new(StepClock::new(Duration::from_micros(1)))
}

/// A schedule of stages that run in order: the tasks are numbered stage by stage, every task of a
/// stage has an edge to every task of the next, and every priority is 0. An empty stage is
/// dropped.
///
/// # Panics
///
/// If the stages have more than `u32::MAX` tasks.
#[must_use]
pub fn staged_schedule(tasks_per_stage: impl IntoIterator<Item = usize>) -> Schedule {
    let stages: Vec<u32> = tasks_per_stage
        .into_iter()
        .filter(|&len| len > 0)
        .map(|len| u32::try_from(len).expect("fewer than u32::MAX tasks"))
        .collect();
    let mut start = 0u32;
    let mut tasks = Vec::new();
    for (index, &len) in stages.iter().enumerate() {
        let next_start = start + len;
        let next_len = stages.get(index + 1).copied().unwrap_or(0);
        for _ in 0..len {
            tasks.push(ScheduledTask {
                priority: 0,
                successors: (next_start..next_start + next_len).map(TaskIndex::new),
            });
        }
        start = next_start;
    }
    Schedule::from_successors(tasks).expect("stages form a valid schedule")
}
