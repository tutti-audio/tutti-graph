//! The worker pool of the tutti graph.
//!
//! A [`Schedule`] lists the tasks of one block in stages. [`ThreadPool::for_each`] runs every task
//! once, on the calling thread and on every worker that joins before the block finishes. A task
//! starts only after every task of an earlier stage has finished, and sees that task's writes. The
//! pool knows no graph: a task is a [`TaskId`] the caller's closure turns into work.
//!
//! ```
//! use std::sync::atomic::{AtomicU32, Ordering};
//! use tutti_graph_pool::{Schedule, TaskId, ThreadPoolBuilder};
//!
//! // Two stages: tasks 0 and 1 are independent, task 2 runs after both.
//! let schedule = Schedule::new([
//!     vec![TaskId::new(0), TaskId::new(1)],
//!     vec![TaskId::new(2)],
//! ])
//! .unwrap();
//!
//! // No workers: the calling thread runs the tasks in schedule order.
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

pub use idle::{Clock, CountedBudget, SpinBudget, TimedBudget};
pub use pool::{BuildError, ThreadBuilder, ThreadPool, ThreadPoolBuilder};
pub use schedule::{Schedule, ScheduleError, TaskId};
