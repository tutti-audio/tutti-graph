//! R98, I30: dropping the pool sets the stopped phase and every worker's `run` returns; the pool
//! joins no thread it did not start.

use std::sync::{Arc, Mutex};

use tutti_graph_pool::ThreadPoolBuilder;
use tutti_graph_pool::testing::step_budget;

use crate::rig::{Rig, do_busy_work, schedule_with_widths};

#[test]
fn dropping_the_pool_returns_every_worker_from_run() {
    for workers in [1, 4, 9] {
        let mut rig = Rig::new(workers);
        let schedule = schedule_with_widths(&[workers as u32 * 2, 3]);
        for _ in 0..20 {
            rig.pool()
                .for_each(&schedule, |task| do_busy_work(task.get()));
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
        .spin_budget(step_budget())
        .workers(2)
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
