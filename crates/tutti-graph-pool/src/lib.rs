//! A thread pool for real-time work: it runs a set of tasks, each after the ones it depends on.
//!
//! Your program splits a piece of work into *tasks* and says which must finish before which. The
//! pool runs them all, on the calling thread and on any worker threads that join in. It is made for
//! audio, where the thread that calls must never wait for a worker that has not started.
//!
//! Most programs use
//! [`tutti-graph`](https://github.com/tutti-audio/tutti-graph/tree/main/crates/tutti-graph), which
//! sets up and drives this pool for them.
//!
//! # Quick start
//!
//! ```
//! use std::sync::atomic::{AtomicU32, Ordering};
//! use tutti_graph_pool::{Schedule, ScheduledTask, TaskIndex, ThreadPoolBuilder};
//!
//! // Three tasks. Task 2 must wait for tasks 0 and 1; a higher priority is more urgent.
//! let task = |successors: Vec<TaskIndex>| ScheduledTask { priority: 0, successors };
//! let schedule = Schedule::from_successors([
//!     task(vec![TaskIndex::new(2)]),
//!     task(vec![TaskIndex::new(2)]),
//!     task(vec![]),
//! ])?;
//!
//! // A pool with no worker threads: the calling thread runs every task.
//! let mut pool = ThreadPoolBuilder::new().build()?;
//! let ran = AtomicU32::new(0);
//! pool.for_each(&schedule, |_task| {
//!     ran.fetch_add(1, Ordering::Relaxed);
//! });
//! assert_eq!(ran.into_inner(), 3);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # What do you want to do?
//!
//! - **Describe the work.** A [`Schedule`] holds the tasks, their order and their priorities.
//! - **Make a pool.** [`ThreadPoolBuilder`], then [`ThreadPool::for_each`].
//! - **Give each thread its own scratch space.** [`ThreadPool::for_each_with_thread`].
//! - **Choose how long idle threads keep looking for work.** [`SpinBudget`].
//!
//! # Threads
//!
//! The pool starts no thread and joins none. Each worker is handed to your
//! [spawn handler](ThreadPoolBuilder::spawn_handler), which runs it on a thread of its own.
//! Dropping the [`ThreadPool`] makes every worker return.
//!
//! The pool works with any number of workers, including none, and with workers that start late or
//! never.
//!
//! # Crate features
//!
//! - `testing` (off by default): the `testing` module, with a clock you step by hand and a
//!   ready-made schedule. For tests only.
//!
//! The crate needs the standard library and native 64-bit atomics.
#![deny(unsafe_op_in_unsafe_fn)]
#![cfg_attr(docsrs, feature(doc_cfg))]
// The render path has no panic of its own: a node or a plugin may panic and its guard catches that, tutti's code does
// not. A test (a unit test or a test binary, which is another crate) may use all four.
#![cfg_attr(
    not(test),
    deny(
        clippy::panic,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing
    )
)]
#![deny(clippy::undocumented_unsafe_blocks)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-graph-pool needs native 64-bit atomics: its threads share a block's schedule. \
     There is no pure form of the graph: call the processors of tutti-dsp on \
     tutti-buffers views."
);

mod cell;
mod dispatch;
mod idle;
mod pool;
mod queue;
mod schedule;
mod state;
mod sync;
#[cfg(feature = "testing")]
#[cfg_attr(docsrs, doc(cfg(feature = "testing")))]
#[expect(
    clippy::expect_used,
    reason = "helpers for the tests of code that builds a pool: their panics are documented and fail the test that calls them"
)]
pub mod testing;

pub use cell::{ExclusiveCell, ExclusiveGuard};
pub use idle::{Clock, MonotonicClock, SpinBudget};
pub use pool::{PerThread, ThreadBuilder, ThreadPool, ThreadPoolBuildError, ThreadPoolBuilder};
pub use schedule::{Schedule, ScheduleError, ScheduledTask, TaskIndex};

// The README's example, compiled as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
