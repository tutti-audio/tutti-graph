//! The worker pool of the tutti graph.
//!
//! A [`Schedule`] is a directed acyclic graph of tasks with a priority per task, built from the
//! successors of each task. [`ThreadPool::for_each`] runs every task once, on the calling thread
//! and on every worker that joins before the block finishes. A task starts when its last
//! predecessor finishes, and sees the writes of all its predecessors. The pool knows no graph
//! beyond that: a task is a [`TaskIndex`], its number in the schedule, which the caller's closure
//! turns into work.
//!
//! ```
//! use std::sync::atomic::{AtomicU32, Ordering};
//! use tutti_graph_pool::{Schedule, ScheduledTask, TaskIndex, ThreadPoolBuilder};
//!
//! // Tasks 0 and 1 are independent; task 2 runs after both. Priorities are 0.
//! let successors = [vec![TaskIndex::new(2)], vec![TaskIndex::new(2)], vec![]];
//! let schedule = Schedule::from_successors(successors.map(|list| ScheduledTask { priority: 0, successors: list })).unwrap();
//!
//! // No workers: the calling thread runs every task. `.spin_budget(budget)` sets the idle
//! // budget; the default is `SpinBudget::default()`.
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
//! entered.
//!
//! # The executor
//!
//! Every task has a counter of the predecessors that have not finished. The thread whose
//! decrement brings it to zero owns the task: it stores the task's predecessor count back (no
//! other decrement can arrive in this block) and either continues with it or queues it. After a
//! task a thread continues with the ready successor of highest priority and pushes the other
//! ready ones to the ready queue, a bounded multi-producer multi-consumer FIFO allocated with the
//! schedule and with room for at least as many items as it has tasks, so a push is never refused. A counter
//! of the tasks not yet finished ends the block at zero. The dispatch is eager and has no work
//! stealing, so it is a greedy list schedule on however many threads join.
//!
//! # Idling
//!
//! A thread that finds no ready task spins, and the [`SpinBudget`] says for how long, in time on a
//! [`Clock`]: the caller yields after 250 us and never sleeps, and a worker parks after 15 us,
//! unless set otherwise. A push of ready tasks unparks at most as many sleeping workers as it
//! pushed. The default budget reads a [`MonotonicClock`] (`web_time::Instant`, so it also runs on
//! the web); [`ThreadPoolBuilder::spin_budget`] sets another, built from the driver's buffer
//! period or on a clock of the session's own. With the `testing` feature, the `testing` module holds a clock that steps a
//! fixed time at each read, which the loom models and the tests use, and a schedule of stages.
//!
//! # Unsafe code
//!
//! Two places hold `unsafe`: the [`ExclusiveCell`] of a node's processor and of each participant's
//! [`PerThread`] value (its own module, with `SAFETY` comments), and the pool's job, below.
//!
//! A worker counted inside a block dereferences the caller's job on the caller's stack; the caller
//! does not clear the job or return until no worker is counted inside. The panic slot is a cell
//! that the first thread to panic writes and the caller reads after the latch, with no lock; a
//! payload that loses the claim is forgotten, never freed on a pool thread.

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
