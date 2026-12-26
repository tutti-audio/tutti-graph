//! Helpers for testing code that uses a pool: a clock you step by reading it, and a ready-made
//! schedule.

use std::sync::Arc;
// std's atomic, not the crate's `sync` one: under `--cfg loom` a model creates the clock inside its
// closure, so its state is fresh per execution, and the step is not a scheduling point that loom
// would explore.
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::{Clock, Schedule, ScheduledTask, SpinBudget, TaskIndex};

/// A [`Clock`] that moves forward by a fixed step each time it is read.
///
/// The first reading is zero, the next one step, and so on, whichever thread reads. So a
/// [`SpinBudget`] on it is a count of reads, and a test does not depend on real time. Clones share
/// the count.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use tutti_graph_pool::Clock;
/// use tutti_graph_pool::testing::StepClock;
///
/// let clock = StepClock::new(Duration::from_micros(1));
/// assert_eq!(clock.now(), Duration::ZERO);
/// assert_eq!(clock.now(), Duration::from_micros(1));
/// assert_eq!(clock.reads(), 2);
/// ```
#[derive(Clone, Debug)]
pub struct StepClock {
    reads: Arc<AtomicU64>,
    step: Duration,
}

impl StepClock {
    /// Creates a clock that moves by `step` at each read.
    ///
    /// # Panics
    ///
    /// Reading it panics once `step` times the number of reads overflows a [`Duration`].
    ///
    /// See [`StepClock`] for an example.
    #[must_use]
    pub fn new(step: Duration) -> Self {
        Self {
            reads: Arc::new(AtomicU64::new(0)),
            step,
        }
    }

    /// Returns how many times the clock and its clones have been read.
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

/// Returns a [`SpinBudget`] with the default times on a [`StepClock`] of one microsecond.
///
/// The calling thread then yields at its 250th clock read after the first, and a worker sleeps at
/// its 15th.
#[must_use]
pub fn step_budget() -> SpinBudget {
    SpinBudget::new(StepClock::new(Duration::from_micros(1)))
}

/// Creates a schedule of stages that run one after another.
///
/// Each entry of `tasks_per_stage` is a stage with that many tasks. Every task of a stage waits for
/// all tasks of the one before. Tasks are numbered stage by stage, all with priority 0, and empty
/// stages are dropped.
///
/// # Panics
///
/// Panics if there are more than `u32::MAX` tasks.
///
/// # Examples
///
/// ```
/// use tutti_graph_pool::testing::staged_schedule;
///
/// // Two tasks, then three that wait for both.
/// let schedule = staged_schedule([2, 3]);
/// assert_eq!((schedule.len(), schedule.edge_count()), (5, 6));
/// assert_eq!(schedule.roots().count(), 2);
/// ```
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
