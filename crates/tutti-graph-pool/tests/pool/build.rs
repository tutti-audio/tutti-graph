//! The builder's refusals.

use std::io;
use std::sync::{Arc, Mutex};

use tutti_graph_pool::testing::step_budget;
use tutti_graph_pool::{ThreadPoolBuildError, ThreadPoolBuilder};

#[test]
fn more_workers_than_the_pool_counts_are_refused() {
    let error = ThreadPoolBuilder::new()
        .spin_budget(step_budget())
        .num_threads(ThreadPoolBuilder::MAX_THREADS + 1)
        .spawn_handler(|_| Ok(()))
        .build()
        .unwrap_err();
    assert!(matches!(
        error,
        ThreadPoolBuildError::TooManyThreads { requested, max }
            if requested == ThreadPoolBuilder::MAX_THREADS + 1 && max == ThreadPoolBuilder::MAX_THREADS
    ));
}

#[test]
fn workers_with_no_spawn_handler_are_refused() {
    let error = ThreadPoolBuilder::new()
        .spin_budget(step_budget())
        .num_threads(2)
        .build()
        .unwrap_err();
    assert!(matches!(
        error,
        ThreadPoolBuildError::NoSpawnHandler { workers: 2 }
    ));
}

#[test]
fn a_refusing_handler_fails_the_build_and_stops_the_workers_handed_out() {
    let handed = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&handed);
    let error = ThreadPoolBuilder::new()
        .spin_budget(step_budget())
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
    assert!(matches!(
        error,
        ThreadPoolBuildError::SpawnFailure {
            worker_index: 1,
            ..
        }
    ));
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
    assert_eq!(
        ThreadPoolBuilder::new()
            .spin_budget(step_budget())
            .build()
            .unwrap()
            .num_threads(),
        0
    );
}

#[test]
fn the_participants_are_the_workers_and_the_caller() {
    for workers in [0, 1, 3, 9] {
        let handed = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&handed);
        let pool = ThreadPoolBuilder::new()
            .spin_budget(step_budget())
            .num_threads(workers)
            .spawn_handler(move |worker| {
                sink.lock().unwrap().push(worker);
                Ok(())
            })
            .build()
            .unwrap();
        assert_eq!(pool.num_threads(), workers);
        assert_eq!(pool.participants(), workers + 1);
    }
}

#[test]
fn a_builder_with_its_handler_moves_to_another_thread() {
    let builder = ThreadPoolBuilder::new()
        .spin_budget(step_budget())
        .num_threads(2)
        .spawn_handler(|_| Ok(()));
    let pool = std::thread::spawn(move || builder.build())
        .join()
        .unwrap()
        .unwrap();
    assert_eq!(pool.num_threads(), 2);
}

#[test]
fn a_pool_built_with_no_setting_runs_a_schedule() {
    let schedule = crate::rig::schedule_of(&[1, 1, 1]);
    let mut pool = ThreadPoolBuilder::new().build().unwrap();
    let ran = std::sync::atomic::AtomicU32::new(0);
    pool.for_each(&schedule, |_task| {
        ran.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    });
    assert_eq!(ran.into_inner(), 3);
}
