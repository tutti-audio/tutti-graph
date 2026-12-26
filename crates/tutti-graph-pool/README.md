# tutti-graph-pool

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-graph/blob/main/Cargo.toml)
[![ci](https://github.com/tutti-audio/tutti-graph/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-graph/actions/workflows/ci.yml)

A thread pool for real-time work: it runs a set of tasks, each after the ones it depends on.

**Most programs use [`tutti-graph`](https://github.com/tutti-audio/tutti-graph/tree/main/crates/tutti-graph)**, which drives this pool for them.

- Runs independent tasks on several threads at once.
- The calling thread works too, and never waits for a worker that has not started.
- Running the tasks never allocates or takes a lock.
- You start the threads, so you set their priority.

## Example

```toml
[dependencies]
tutti-graph-pool = { git = "https://github.com/tutti-audio/tutti-graph" }
```

Two tasks, then a third that needs both:

```rust
use std::sync::atomic::{AtomicU32, Ordering};
use tutti_graph_pool::{Schedule, ScheduledTask, TaskIndex, ThreadPoolBuilder};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Three tasks. Task 2 must wait for tasks 0 and 1; a higher priority is more urgent.
    let task = |successors: Vec<TaskIndex>| ScheduledTask { priority: 0, successors };
    let schedule = Schedule::from_successors([
        task(vec![TaskIndex::new(2)]),
        task(vec![TaskIndex::new(2)]),
        task(vec![]),
    ])?;

    // A pool with no worker threads: the calling thread runs every task.
    let mut pool = ThreadPoolBuilder::new().build()?;
    let ran = AtomicU32::new(0);
    pool.for_each(&schedule, |_task| {
        ran.fetch_add(1, Ordering::Relaxed);
    });
    assert_eq!(ran.into_inner(), 3);
    Ok(())
}
```

Build the documentation with `cargo doc --open -p tutti-graph-pool`. The rules the pool follows are in [the reference](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/README.md) ([the pool](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/requirements/pool.md), [exclusion of a processor](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/renderer/exclusion.md)); how it is built and tested is in [the contributor guide](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/crates/pool.md).

It needs the standard library and native 64-bit atomics, and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-graph/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-graph/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
