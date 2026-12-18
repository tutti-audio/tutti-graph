//! Helpers for testing code that builds a pool: a clock that steps a fixed time at each read.

use std::sync::Arc;
// std's atomic, not the crate's `sync` one: under `--cfg loom` a model creates the clock inside its
// closure, so its state is fresh per execution, and the step is not a scheduling point that loom
// would explore.
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::{Clock, SpinBudget};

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
