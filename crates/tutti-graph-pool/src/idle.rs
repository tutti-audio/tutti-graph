//! The idle policy: what a thread does while the task it needs is not takeable yet.

use std::time::Duration;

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

/// How many empty waits pass between two reads of the clock.
const CLOCK_EVERY: u32 = 64;

/// How long a thread that waits at a stage boundary spins before it gives way.
///
/// The caller yields once when its budget is spent, on Linux and Android, and spins on elsewhere;
/// it never leaves while tasks remain. A worker leaves the block when its budget is spent: it
/// holds no task then, because it takes one only when its stage is open.
///
/// A budget is a span of time read from a clock the session passes in, or a count of empty waits.
/// Time is read every 64 empty waits, so a wait overshoots by at most that many spins.
#[derive(Clone, Copy, Debug)]
pub struct SpinBudget {
    caller: Limit,
    worker: Limit,
}

#[derive(Clone, Copy, Debug)]
enum Limit {
    Time {
        clock: fn() -> Duration,
        after: Duration,
    },
    Spins(u32),
}

impl SpinBudget {
    /// The time the caller spins before one yield, by default.
    pub const CALLER_YIELD_AFTER: Duration = Duration::from_micros(250);
    /// The time a worker spins at a stage boundary before it leaves the block, by default.
    pub const WORKER_LEAVE_AFTER: Duration = Duration::from_micros(15);

    /// A budget in time, read from `clock`: the time since a fixed origin, which never goes back.
    /// The defaults are [`CALLER_YIELD_AFTER`](Self::CALLER_YIELD_AFTER) and
    /// [`WORKER_LEAVE_AFTER`](Self::WORKER_LEAVE_AFTER).
    #[must_use]
    pub const fn new(clock: fn() -> Duration) -> Self {
        Self {
            caller: Limit::Time {
                clock,
                after: Self::CALLER_YIELD_AFTER,
            },
            worker: Limit::Time {
                clock,
                after: Self::WORKER_LEAVE_AFTER,
            },
        }
    }

    /// A budget in empty waits, with no clock: the caller yields at every `caller_yield_every`th
    /// empty wait and a worker leaves at its `worker_leave_after`th. A count of zero is one.
    #[must_use]
    pub const fn counted(caller_yield_every: u32, worker_leave_after: u32) -> Self {
        Self {
            caller: Limit::Spins(caller_yield_every),
            worker: Limit::Spins(worker_leave_after),
        }
    }

    /// The same budget with the caller yielding after `after`. A counted budget is unchanged.
    #[must_use]
    pub const fn caller_yield_after(mut self, after: Duration) -> Self {
        if let Limit::Time { clock, .. } = self.caller {
            self.caller = Limit::Time { clock, after };
        }
        self
    }

    /// The same budget with a worker leaving after `after`. A counted budget is unchanged.
    #[must_use]
    pub const fn worker_leave_after(mut self, after: Duration) -> Self {
        if let Limit::Time { clock, .. } = self.worker {
            self.worker = Limit::Time { clock, after };
        }
        self
    }
}

impl Default for SpinBudget {
    /// A budget in counts, for a pool with no clock: the caller yields every 16384 empty waits
    /// and a worker leaves on its 1024th.
    fn default() -> Self {
        Self::counted(1 << 14, 1 << 10)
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
pub(crate) enum Wait {
    /// Keep waiting.
    Stay,
    /// Leave the block: the thread holds no task.
    Leave,
}

/// One thread's wait for progress. It restarts whenever the progress count it is shown moves.
#[derive(Debug)]
pub(crate) struct Idle {
    role: Role,
    limit: Limit,
    spins: u32,
    started: Option<Duration>,
    progress: u32,
}

impl Idle {
    pub(crate) fn new(role: Role, budget: &SpinBudget, progress: u32) -> Self {
        let limit = match role {
            Role::Caller => budget.caller,
            Role::Worker => budget.worker,
        };
        Self {
            role,
            limit,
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
    pub(crate) fn wait(&mut self, progress: u32) -> Wait {
        if progress != self.progress {
            self.reset(progress);
        }
        spin_loop();
        self.spins = self.spins.saturating_add(1);
        if !self.spent() {
            return Wait::Stay;
        }
        match self.role {
            Role::Worker => Wait::Leave,
            Role::Caller => {
                yielding::yield_once();
                self.reset(progress);
                Wait::Stay
            }
        }
    }

    fn spent(&mut self) -> bool {
        match self.limit {
            Limit::Spins(count) => self.spins >= count.max(1),
            Limit::Time { clock, after } => {
                let first = self.started.is_none();
                if !first && !self.spins.is_multiple_of(CLOCK_EVERY) {
                    return false;
                }
                let now = clock();
                match self.started {
                    None => {
                        self.started = Some(now);
                        false
                    }
                    Some(start) => now.saturating_sub(start) >= after,
                }
            }
        }
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        static NOW: Cell<Duration> = const { Cell::new(Duration::ZERO) };
        static READS: Cell<u32> = const { Cell::new(0) };
    }

    fn clock() -> Duration {
        READS.with(|reads| reads.set(reads.get() + 1));
        NOW.with(Cell::get)
    }

    fn set_now(micros: u64) {
        NOW.with(|now| now.set(Duration::from_micros(micros)));
        READS.with(|reads| reads.set(0));
    }

    #[test]
    fn a_counted_worker_leaves_on_its_third_empty_wait() {
        let mut idle = Idle::new(Role::Worker, &SpinBudget::counted(2, 3), 0);
        assert_eq!(idle.wait(0), Wait::Stay);
        assert_eq!(idle.wait(0), Wait::Stay);
        assert_eq!(idle.wait(0), Wait::Leave);
    }

    #[test]
    fn a_counted_caller_stays_and_starts_over_at_every_second_wait() {
        let mut idle = Idle::new(Role::Caller, &SpinBudget::counted(2, 3), 0);
        for _ in 0..10 {
            assert_eq!(idle.wait(0), Wait::Stay);
        }
        assert_eq!(idle.spins, 0, "the tenth wait is the fifth yield");
    }

    #[test]
    fn progress_restarts_the_wait() {
        let mut idle = Idle::new(Role::Worker, &SpinBudget::counted(2, 3), 0);
        assert_eq!(idle.wait(0), Wait::Stay);
        assert_eq!(idle.wait(0), Wait::Stay);
        assert_eq!(idle.wait(1), Wait::Stay, "finished moved");
        assert_eq!(idle.wait(1), Wait::Stay);
        assert_eq!(idle.wait(1), Wait::Leave);
    }

    #[test]
    fn a_timed_worker_leaves_when_its_budget_has_passed_on_a_clock_read() {
        set_now(1_000);
        let budget = SpinBudget::new(clock);
        let mut idle = Idle::new(Role::Worker, &budget, 0);
        // The first wait reads the clock and starts the timer.
        assert_eq!(idle.wait(0), Wait::Stay);
        // 14 us pass: inside the 15 us budget, however many waits read the clock.
        set_now(1_014);
        for _ in 0..(CLOCK_EVERY * 2) {
            assert_eq!(idle.wait(0), Wait::Stay);
        }
        set_now(1_015);
        let mut waits = 0;
        while idle.wait(0) == Wait::Stay {
            waits += 1;
            assert!(
                waits <= CLOCK_EVERY,
                "the clock is read at least every 64 waits"
            );
        }
    }

    #[test]
    fn a_timed_wait_reads_the_clock_once_per_64_waits() {
        set_now(0);
        let budget = SpinBudget::new(clock).worker_leave_after(Duration::from_secs(1));
        let mut idle = Idle::new(Role::Worker, &budget, 0);
        for _ in 0..(CLOCK_EVERY * 3) {
            assert_eq!(idle.wait(0), Wait::Stay);
        }
        let reads = READS.with(Cell::get);
        assert_eq!(reads, 1 + 3, "the start, then one read per 64 waits");
    }
}
