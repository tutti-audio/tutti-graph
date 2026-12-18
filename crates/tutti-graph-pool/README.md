# tutti-graph-pool

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-graph/blob/main/Cargo.toml)

The worker pool of the tutti graph. A `Schedule` says how many tasks each stage of one block has, the tasks being numbered in the order they run; `ThreadPool::for_each` runs every task once, on the calling thread and on every worker that joins before the block ends, and a task starts only after every task of an earlier stage has finished. The pool knows no graph: a task is its position in the schedule, which the caller's closure turns into work.

```rust
use tutti_graph_pool::{Schedule, ThreadPoolBuilder};

// Two stages: tasks 0 and 1 are independent, task 2 runs after both.
let schedule = Schedule::new([2, 1]).unwrap();

// No workers: the calling thread runs the tasks in schedule order. A pool with workers starts
// them through `spawn_handler`; the pool starts no thread itself.
// `.spin_budget(budget)` sets the idle budget; the default is `SpinBudget::default()`.
let mut pool = ThreadPoolBuilder::new().build().unwrap();

let ran = std::sync::atomic::AtomicU32::new(0);
pool.for_each(&schedule, |_task| {
    ran.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
});
assert_eq!(ran.into_inner(), 3);
```

A thread that waits at a stage boundary spins for a `SpinBudget`, in time on a `Clock`: the caller yields after 250 µs and a worker leaves the block after 15 µs, unless set otherwise. The default budget reads a `MonotonicClock` (`web_time::Instant`, so it also runs on the web); `ThreadPoolBuilder::spin_budget` sets another. The crate's `testing` module has a clock that steps a fixed time at each read, for tests.

`for_each` allocates, frees, locks and waits for nothing but the tasks in flight on threads that already entered: it never waits for a worker that has not joined. Dropping the pool stops it and wakes every worker, whose `run` then returns; the executor that started the threads joins them.

This is the only crate of the graph with `unsafe`: one block, a worker that dereferences the caller's job while it is counted inside the block. The loom models in `tests/loom.rs` run the shipped code.

## Minimum Rust version

Requires Rust 1.100 or later. The minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-graph/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-graph/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
