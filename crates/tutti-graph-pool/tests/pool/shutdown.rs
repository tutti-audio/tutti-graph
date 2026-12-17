//! R98, I30: dropping the pool sets the stopped phase and every worker's `run` returns; the pool
//! joins no thread it did not start.

use std::sync::{Arc, Mutex};

use tutti_graph_pool::ThreadPoolBuilder;

use crate::rig::{Rig, busy, schedule_of};

#[test]
fn dropping_the_pool_returns_every_workers_run() {
    for workers in [1, 4, 9] {
        let mut rig = Rig::new(workers);
        let schedule = schedule_of(&[workers as u32 * 2, 3]);
        for _ in 0..20 {
            rig.pool().for_each(&schedule, |task| busy(task.get()));
        }
        // `shutdown` joins each thread, so it returns only if every `run` returned.
        rig.shutdown();
    }
}

#[test]
fn workers_that_never_ran_a_block_return_at_once_when_the_pool_is_dropped() {
    let mut rig = Rig::new(5);
    rig.shutdown();
}

#[test]
fn a_worker_run_after_the_pool_was_dropped_returns_at_once() {
    let kept = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&kept);
    let pool = ThreadPoolBuilder::new()
        .num_threads(2)
        .spawn_handler(move |worker| {
            sink.lock().unwrap().push(worker);
            Ok(())
        })
        .build()
        .unwrap();
    drop(pool);
    for worker in kept.lock().unwrap().drain(..) {
        worker.run();
    }
}

#[test]
fn the_pool_starts_no_thread_of_its_own() {
    // The handler runs on the building thread and is the only place a thread is started.
    let builder_thread = std::thread::current().id();
    let handed = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&handed);
    let pool = ThreadPoolBuilder::new()
        .num_threads(3)
        .spawn_handler(move |worker| {
            assert_eq!(std::thread::current().id(), builder_thread);
            assert_eq!(
                worker.name(),
                format!("tutti-graph-worker-{}", worker.index())
            );
            sink.lock().unwrap().push(worker.index());
            Ok(())
        })
        .build()
        .unwrap();
    assert_eq!(*handed.lock().unwrap(), [0, 1, 2]);
    assert_eq!(pool.num_threads(), 3);
}
