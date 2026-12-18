//! The pool starts no thread of its own: a thread exists only where the spawn handler starts one.
//!
//! This is its own binary because it counts the threads of the whole process, which holds only
//! while no other test starts or ends one (nextest gives each test a process of its own; a binary
//! with a single test gives the same under `cargo test`).
#![cfg(all(target_os = "linux", not(loom)))]

use std::sync::{Arc, Mutex};

use tutti_graph_pool::testing::step_budget;
use tutti_graph_pool::{Schedule, TaskId, ThreadPoolBuilder};

/// The number of threads in this process, read from the kernel.
fn threads() -> usize {
    std::fs::read_dir("/proc/self/task").unwrap().count()
}

#[test]
fn the_pool_starts_no_thread_of_its_own() {
    let before = threads();
    let builder_thread = std::thread::current().id();
    let handed = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&handed);
    let mut pool = ThreadPoolBuilder::new()
        .spin(step_budget())
        .num_threads(3)
        .spawn_handler(move |worker| {
            assert_eq!(std::thread::current().id(), builder_thread);
            assert_eq!(
                worker.name(),
                format!("tutti-graph-worker-{}", worker.index())
            );
            sink.lock().unwrap().push(worker);
            Ok(())
        })
        .build()
        .unwrap();
    assert_eq!(
        handed.lock().unwrap().len(),
        3,
        "one worker per handler call"
    );
    assert_eq!(threads(), before, "building the pool started a thread");

    // The caller runs the whole block while no worker has been started.
    let schedule =
        Schedule::new([vec![TaskId::new(0), TaskId::new(1)], vec![TaskId::new(2)]]).unwrap();
    let ran = std::sync::atomic::AtomicU32::new(0);
    pool.for_each(&schedule, |_| {
        ran.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    });
    assert_eq!(ran.into_inner(), 3);
    assert_eq!(threads(), before, "running a block started a thread");

    drop(pool);
    for worker in handed.lock().unwrap().drain(..) {
        worker.run();
    }
    assert_eq!(threads(), before, "stopping the pool started a thread");
}
