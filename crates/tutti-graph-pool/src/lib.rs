//! The worker pool of the tutti graph.
//!
//! A [`Schedule`] says how many tasks each stage of one block has; the tasks are numbered in the
//! order they run. [`ThreadPool::for_each`] runs every task
//! once, on the calling thread and on every worker that joins before the block finishes. A task
//! starts only after every task of an earlier stage has finished, and sees that task's writes. The
//! pool knows no graph: a task is a [`TaskId`], its position in the schedule, which the caller's
//! closure turns into work.
//!
//! ```
//! use std::sync::atomic::{AtomicU32, Ordering};
//! use tutti_graph_pool::{Schedule, ThreadPoolBuilder};
//!
//! // Two stages: tasks 0 and 1 are independent, task 2 runs after both.
//! let schedule = Schedule::new([2, 1]).unwrap();
//!
//! // No workers: the calling thread runs the tasks in schedule order. `.spin_budget(budget)` sets the
//! // idle budget; the default is `SpinBudget::default()`.
//! let mut pool = ThreadPoolBuilder::new().build().unwrap();
//! let ran = AtomicU32::new(0);
//! pool.for_each(&schedule, |_task| {
//!     ran.fetch_add(1, Ordering::Relaxed);
//! });
//! assert_eq!(ran.into_inner(), 3);
//! ```
//!
//! # Threads
//!
//! The pool starts no thread and joins none. A worker is handed to the
//! [spawn handler](ThreadPoolBuilder::spawn_handler) as a [`ThreadBuilder`], and whoever owns the
//! threads calls [`ThreadBuilder::run`] on one. Dropping the [`ThreadPool`] sets a stopped phase
//! and unparks every worker, whose `run` then returns.
//!
//! The pool is correct with any number of workers, including none and including workers that
//! start late or never: the caller works in every block and never waits for a worker that has not
//! entered. The dispatch is eager (a thread takes the next task as soon as its stage is open), has
//! no work stealing, and so a greedy list schedule on however many threads join.
//!
//! # Idling
//!
//! A thread that waits at a stage boundary spins, and the [`SpinBudget`] says for how long, in
//! time on a [`Clock`]: the caller yields after 250 us and a worker leaves the block after 15 us,
//! unless set otherwise. The default budget reads a [`MonotonicClock`] (`web_time::Instant`, so it
//! also runs on the web); [`ThreadPoolBuilder::spin_budget`] sets another, built from the driver's buffer
//! period or on a clock of the session's own. The [`testing`] module holds a clock that steps a
//! fixed time at each read, which the loom models and the tests use.
//!
//! # Unsafe code
//!
//! Two blocks. A worker counted inside a block dereferences the caller's job on the caller's
//! stack; the caller does not clear the job or return until no worker is counted inside. The
//! panic slot is a cell that the first thread to panic writes and the caller reads after the
//! latch, with no lock; a payload that loses the claim is forgotten, never freed on a pool thread.

#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks)]

mod dispatch;
mod idle;
mod pool;
mod schedule;
mod state;
mod sync;
pub mod testing;

pub use idle::{Clock, MonotonicClock, SpinBudget};
pub use pool::{ThreadBuilder, ThreadPool, ThreadPoolBuildError, ThreadPoolBuilder};
pub use schedule::{Schedule, ScheduleError, TaskId};
