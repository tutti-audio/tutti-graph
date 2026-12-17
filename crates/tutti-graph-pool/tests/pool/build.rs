//! The builder's refusals.

use std::io;
use std::sync::{Arc, Mutex};

use tutti_graph_pool::{BuildError, ThreadPoolBuilder};

#[test]
fn more_workers_than_the_pool_counts_are_refused() {
    let error = ThreadPoolBuilder::new()
        .num_threads(ThreadPoolBuilder::MAX_THREADS + 1)
        .spawn_handler(|_| Ok(()))
        .build()
        .unwrap_err();
    assert!(matches!(
        error,
        BuildError::TooManyThreads { requested, max }
            if requested == ThreadPoolBuilder::MAX_THREADS + 1 && max == ThreadPoolBuilder::MAX_THREADS
    ));
}

#[test]
fn workers_with_no_spawn_handler_are_refused() {
    let error = ThreadPoolBuilder::new().num_threads(2).build().unwrap_err();
    assert!(matches!(error, BuildError::NoSpawnHandler { workers: 2 }));
}

#[test]
fn a_refusing_handler_fails_the_build_and_stops_the_workers_handed_out() {
    let handed = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&handed);
    let error = ThreadPoolBuilder::new()
        .num_threads(3)
        .spawn_handler(move |worker| {
            if worker.index() == 1 {
                return Err(io::Error::other("no thread"));
            }
            sink.lock().unwrap().push(worker);
            Ok(())
        })
        .build()
        .unwrap_err();
    assert!(matches!(error, BuildError::Spawn { index: 1, .. }));
    assert!(
        std::error::Error::source(&error).is_some(),
        "the cause is kept"
    );
    // The pool was dropped: the one worker handed out returns at once.
    for worker in handed.lock().unwrap().drain(..) {
        worker.run();
    }
}

#[test]
fn no_worker_needs_no_handler() {
    assert_eq!(ThreadPoolBuilder::new().build().unwrap().num_threads(), 0);
}
