//! The idle policy: what a thread does while the task it needs is not takeable yet.

use std::time::Duration;

use std::sync::Arc;

use web_time::Instant;

use crate::sync::spin_loop;

#[cfg_attr(
    any(target_os = "linux", target_os = "android"),
    path = "yielding_unix.rs"
)]
#[cfg_attr(
    not(any(target_os = "linux", target_os = "android")),
    path = "yielding_other.rs"
)]
mod yielding;

/// How many empty waits pass between two reads of the clock. A loom model switches threads at
/// every spin, so a worker that must reach its leave inside the model's preemption bound reads the
/// clock at every wait there.
#[cfg(not(loom))]
const CLOCK_EVERY: u32 = 64;
#[cfg(loom)]
const CLOCK_EVERY: u32 = 1;

/// A clock the pool reads while a thread spins: the time since a fixed origin, which never goes
/// back. The session supplies it (a [`SpinBudget`] owns one), so the pool reads the session's
/// time and not a clock of its own.
///
/// `now` is called on the audio thread and on workers, at the first empty wait and every 64 after: it allocates, locks
/// and blocks on nothing. Any `Fn() -> Duration` that is `Send + Sync` is a `Clock`.
pub trait Clock: Send + Sync {
    /// The time since the clock's origin.
    fn now(&self) -> Duration;
}

impl<F> Clock for F
where
    F: Fn() -> Duration + Send + Sync,
{
    fn now(&self) -> Duration {
        self()
    }
}

/// The default [`Clock`]: the time since the clock was made, on a monotonic source that never goes
/// back. The source is `web_time::Instant`: std's `Instant` on native targets and
/// `performance.now()` on the web. It is named for the guarantee it gives, which is the one the
/// pool relies on.
///
/// `now` reads the source and allocates, locks and blocks on nothing.
#[derive(Clone, Copy, Debug)]
pub struct MonotonicClock {
    origin: Instant,
}

impl MonotonicClock {
    /// A clock whose origin is now.
    #[must_use]
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for MonotonicClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for MonotonicClock {
    fn now(&self) -> Duration {
        Instant::now().saturating_duration_since(self.origin)
    }
}

/// How long a thread that waits at a stage boundary spins before it gives way, in time on a
/// [`Clock`].
///
/// The caller yields once after [`CALLER_YIELD_AFTER`](Self::CALLER_YIELD_AFTER) of waiting, on
/// Linux and Android, and spins on elsewhere; it never leaves while tasks remain. A worker leaves
/// the block after [`WORKER_LEAVE_AFTER`](Self::WORKER_LEAVE_AFTER): it takes no task then,
/// because it takes one only when its stage is open. The clock is read at the first empty wait and
/// then every 64 empty waits (a budget of zero is spent at the first), so a wait overshoots by at
/// most that many spins.
///
/// [`SpinBudget::default`] reads a [`MonotonicClock`]; [`SpinBudget::new`] takes the session's own
/// clock, or a test's. The budget is built on the control side; reading the clock allocates
/// nothing.
///
/// A pool keeps its budget for its life. The caller's yield is a share of the block period, so
/// the owner builds the budget from the driver's buffer period and builds a new pool when the
/// device, rate or buffer size changes. The worker's leave follows how fast the OS wakes a parked
/// thread, not the driver.
#[derive(Clone)]
pub struct SpinBudget {
    clock: Arc<dyn Clock>,
    caller_yield_after: Duration,
    worker_leave_after: Duration,
}

impl SpinBudget {
    /// The time the caller spins before one yield, by default.
    pub const CALLER_YIELD_AFTER: Duration = Duration::from_micros(250);
    /// The time a worker spins at a stage boundary before it leaves the block, by default.
    pub const WORKER_LEAVE_AFTER: Duration = Duration::from_micros(15);

    /// A budget with the default times, read from `clock`.
    #[must_use]
    pub fn new(clock: impl Clock + 'static) -> Self {
        Self {
            clock: Arc::new(clock),
            caller_yield_after: Self::CALLER_YIELD_AFTER,
            worker_leave_after: Self::WORKER_LEAVE_AFTER,
        }
    }

    /// The same budget with the caller yielding after `after`.
    #[must_use]
    pub fn caller_yield_after(mut self, after: Duration) -> Self {
        self.caller_yield_after = after;
        self
    }

    /// The same budget with a worker leaving after `after`.
    #[must_use]
    pub fn worker_leave_after(mut self, after: Duration) -> Self {
        self.worker_leave_after = after;
        self
    }
}

impl Default for SpinBudget {
    /// The default times on a [`MonotonicClock`] whose origin is now.
    fn default() -> Self {
        Self::new(MonotonicClock::new())
    }
}

impl std::fmt::Debug for SpinBudget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpinBudget")
            .field("caller_yield_after", &self.caller_yield_after)
            .field("worker_leave_after", &self.worker_leave_after)
            .finish_non_exhaustive()
    }
}

/// Which side of a block a thread is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    /// The thread that called `for_each`.
    Caller,
    /// A thread of the executor that joined the block.
    Worker,
}

/// What an empty wait asks of the thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpinStep {
    /// Keep waiting.
    Stay,
    /// Leave the block: the thread holds no task.
    Leave,
}

/// One thread's wait for progress. It restarts whenever the progress count it is shown moves.
pub(crate) struct SpinWait<'a> {
    role: Role,
    clock: &'a dyn Clock,
    after: Duration,
    spins: u32,
    started: Option<Duration>,
    progress: u32,
}

impl<'a> SpinWait<'a> {
    pub(crate) fn new(role: Role, budget: &'a SpinBudget, progress: u32) -> Self {
        Self {
            role,
            clock: &*budget.clock,
            after: match role {
                Role::Caller => budget.caller_yield_after,
                Role::Worker => budget.worker_leave_after,
            },
            spins: 0,
            started: None,
            progress,
        }
    }

    /// Starts the wait over, as when the thread took a task.
    pub(crate) fn reset(&mut self, progress: u32) {
        self.progress = progress;
        self.spins = 0;
        self.started = None;
    }

    /// One empty wait while the progress count reads `progress`. A caller whose budget is spent
    /// yields once and starts over; a worker whose budget is spent leaves.
    pub(crate) fn spin(&mut self, progress: u32) -> SpinStep {
        if progress != self.progress {
            self.reset(progress);
        }
        spin_loop();
        self.spins = self.spins.saturating_add(1);
        if !self.spent() {
            return SpinStep::Stay;
        }
        match self.role {
            Role::Worker => SpinStep::Leave,
            Role::Caller => {
                yielding::yield_once();
                self.reset(progress);
                SpinStep::Stay
            }
        }
    }

    fn spent(&mut self) -> bool {
        let first = self.started.is_none();
        if !first && !self.spins.is_multiple_of(CLOCK_EVERY) {
            return false;
        }
        let now = self.clock.now();
        let start = *self.started.get_or_insert(now);
        now.saturating_sub(start) >= self.after
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;
    use crate::testing::StepClock;

    const STEP: Duration = Duration::from_micros(1);

    /// A budget on a clock that steps 1 us per read, so a duration of `n` us is `n` reads after the
    /// first one.
    fn budget(clock: &StepClock, caller_steps: u32, worker_steps: u32) -> SpinBudget {
        SpinBudget::new(clock.clone())
            .caller_yield_after(STEP * caller_steps)
            .worker_leave_after(STEP * worker_steps)
    }

    #[test]
    fn the_default_budget_clock_moves_forward() {
        let clock = MonotonicClock::new();
        let first = clock.now();
        std::thread::sleep(Duration::from_millis(2));
        let second = clock.now();
        assert!(second >= first, "{second:?} is before {first:?}");
        assert!(
            second > Duration::ZERO,
            "the clock stayed at its origin across a wait"
        );
    }

    #[test]
    fn the_default_budget_reads_the_monotonic_clock() {
        let budget = SpinBudget::default();
        let spin_wait = SpinWait::new(Role::Worker, &budget, 0);
        let first = spin_wait.clock.now();
        std::thread::sleep(Duration::from_millis(2));
        assert!(spin_wait.clock.now() > first);
    }

    #[test]
    fn a_worker_leaves_on_its_third_clock_read() {
        let clock = StepClock::new(STEP);
        let budget = budget(&clock, 1, 2);
        let mut spin_wait = SpinWait::new(Role::Worker, &budget, 0);
        // Reads fall on waits 1, 64, 128: the first starts the timer, the third is 2 steps on.
        for _ in 0..(2 * CLOCK_EVERY - 1) {
            assert_eq!(spin_wait.spin(0), SpinStep::Stay);
        }
        assert_eq!(spin_wait.spin(0), SpinStep::Leave);
        assert_eq!(clock.reads(), 3);
    }

    #[test]
    fn a_worker_with_a_budget_of_zero_leaves_on_its_first_wait() {
        let clock = StepClock::new(STEP);
        let budget = SpinBudget::new(clock.clone()).worker_leave_after(Duration::ZERO);
        let mut spin_wait = SpinWait::new(Role::Worker, &budget, 0);
        assert_eq!(spin_wait.spin(0), SpinStep::Leave);
        assert_eq!(clock.reads(), 1);
    }

    #[test]
    fn a_caller_stays_and_starts_over_at_its_second_clock_read() {
        let clock = StepClock::new(STEP);
        let budget = budget(&clock, 1, 2);
        let mut spin_wait = SpinWait::new(Role::Caller, &budget, 0);
        for _ in 0..(CLOCK_EVERY - 1) {
            assert_eq!(spin_wait.spin(0), SpinStep::Stay);
        }
        assert_eq!(spin_wait.spins, CLOCK_EVERY - 1);
        assert_eq!(spin_wait.spin(0), SpinStep::Stay);
        assert_eq!(
            spin_wait.spins, 0,
            "the second read is one step on: a yield"
        );
        for _ in 0..(3 * CLOCK_EVERY) {
            assert_eq!(spin_wait.spin(0), SpinStep::Stay, "a caller never leaves");
        }
        assert_eq!(spin_wait.spins, 0, "every second read is a yield");
    }

    #[test]
    fn progress_restarts_the_wait() {
        let clock = StepClock::new(STEP);
        let budget = budget(&clock, 1, 2);
        let mut spin_wait = SpinWait::new(Role::Worker, &budget, 0);
        for _ in 0..(2 * CLOCK_EVERY - 1) {
            assert_eq!(spin_wait.spin(0), SpinStep::Stay);
        }
        assert_eq!(spin_wait.spin(1), SpinStep::Stay, "finished moved");
        for _ in 0..(2 * CLOCK_EVERY - 2) {
            assert_eq!(spin_wait.spin(1), SpinStep::Stay);
        }
        assert_eq!(spin_wait.spin(1), SpinStep::Leave);
    }

    #[test]
    fn a_worker_stays_while_the_clock_reads_inside_its_budget() {
        let clock = StepClock::new(STEP);
        let budget = budget(&clock, 1, 1_000);
        let mut spin_wait = SpinWait::new(Role::Worker, &budget, 0);
        for _ in 0..(CLOCK_EVERY * 100) {
            assert_eq!(spin_wait.spin(0), SpinStep::Stay);
        }
    }

    #[test]
    fn a_wait_reads_the_clock_once_per_64_waits() {
        let clock = StepClock::new(STEP);
        let budget = budget(&clock, 1, 1_000);
        let mut spin_wait = SpinWait::new(Role::Worker, &budget, 0);
        for _ in 0..(CLOCK_EVERY * 3) {
            assert_eq!(spin_wait.spin(0), SpinStep::Stay);
        }
        assert_eq!(
            clock.reads(),
            1 + 3,
            "the start, then one read per 64 waits"
        );
    }
}
