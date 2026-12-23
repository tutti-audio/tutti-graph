# tutti-graph-pool

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-graph/blob/main/Cargo.toml)

The worker pool of the tutti graph. A `Schedule` is a directed acyclic graph of tasks with a priority per task, built from the successors of each task; `ThreadPool::for_each` runs every task once, on the calling thread and on every worker that joins before the block ends, and a task starts when its last predecessor finishes. The pool knows no graph beyond that: a task is its number in the schedule, which the caller's closure turns into work.

```rust
use tutti_graph_pool::{Schedule, ScheduledTask, TaskIndex, ThreadPoolBuilder};

// Tasks 0 and 1 are independent, task 2 runs after both. Priorities are 0.
let successors = [vec![TaskIndex::new(2)], vec![TaskIndex::new(2)], vec![]];
let schedule = Schedule::from_successors(successors.map(|list| ScheduledTask { priority: 0, successors: list })).unwrap();

// No workers: the calling thread runs every task. A pool with workers starts
// them through `spawn_handler`; the pool starts no thread itself.
// `.spin_budget(budget)` sets the idle budget; the default is `SpinBudget::default()`.
let mut pool = ThreadPoolBuilder::new().build().unwrap();

let ran = std::sync::atomic::AtomicU32::new(0);
pool.for_each(&schedule, |_task| {
    ran.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
});
assert_eq!(ran.into_inner(), 3);
```

Each task counts its unfinished predecessors; the thread that finishes the last one owns the task, continues with the ready successor of highest priority and queues the other ready ones in a bounded queue sized by the schedule. A thread that finds no ready task spins for a `SpinBudget`, in time on a `Clock`: the caller yields after 250 µs and never sleeps, and a worker parks after 15 µs, unless set otherwise; a push wakes at most as many workers as it queued. The default budget reads a `MonotonicClock` (`web_time::Instant`, so it also runs on the web); `ThreadPoolBuilder::spin_budget` sets another. The crate's `testing` module has a clock that steps a fixed time at each read, and a schedule of stages, for tests.

`for_each` allocates, frees, locks and waits for nothing but the tasks in flight on threads that already entered: it never waits for a worker that has not joined. Dropping the pool stops it and wakes every worker, whose `run` then returns; the executor that started the threads joins them.

The crate holds `unsafe` in two places, each with its `SAFETY` comments: the `ExclusiveCell` behind a node's processor and each participant's `PerThread` value, and the pool's job, which a worker dereferences while it is counted inside the block, with the panic slot beside it. The loom models in `tests/loom.rs` run the shipped code.

## Specification and guide

The rules this crate follows are in [The tutti-graph Reference](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/README.md): [4.5 The pool](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/requirements/pool.md), [6.5 Exclusion of a processor](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/renderer/exclusion.md). How it is built and tested is in [The Contributor Guide](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/README.md): [`tutti-graph-pool`](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/crates/pool.md), [How to test](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/testing.md).

## Minimum Rust version

Requires Rust 1.100 or later. The minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-graph/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-graph/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
