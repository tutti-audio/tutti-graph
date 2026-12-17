//! R90: a panic in a task makes the other threads leave and resumes on the caller.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::rig::{Rig, WORKER_COUNTS, busy, schedule_of};

fn message(payload: &Box<dyn std::any::Any + Send>) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(ToString::to_string))
        .unwrap_or_default()
}

#[test]
fn a_panic_in_a_task_resumes_on_the_caller_and_the_pool_runs_on() {
    let schedule = schedule_of(&[4, 4, 4]);
    for workers in WORKER_COUNTS {
        let mut rig = Rig::new(workers);
        for failing in [0u32, 5, 11] {
            let result = catch_unwind(AssertUnwindSafe(|| {
                rig.pool().for_each(&schedule, |task| {
                    busy(task.get());
                    assert!(task.get() != failing, "task {} failed", task.get());
                });
            }));
            let payload = result.expect_err("the panic resumes on the caller");
            assert_eq!(message(&payload), format!("task {failing} failed"));

            // The next call is clean: every task once.
            let runs: Vec<AtomicU32> = (0..12).map(|_| AtomicU32::new(0)).collect();
            rig.pool().for_each(&schedule, |task| {
                runs[task.get() as usize].fetch_add(1, Ordering::Relaxed);
            });
            assert!(runs.iter().all(|count| count.load(Ordering::Relaxed) == 1));
        }
    }
}

#[test]
fn a_panic_ends_the_block_without_running_the_stages_after_it() {
    let schedule = schedule_of(&[1, 1, 1, 1]);
    let mut rig = Rig::new(3);
    let ran = AtomicU32::new(0);
    let result = catch_unwind(AssertUnwindSafe(|| {
        rig.pool().for_each(&schedule, |task| {
            ran.fetch_add(1, Ordering::Relaxed);
            assert!(task.get() != 1, "stop");
        });
    }));
    assert!(result.is_err());
    assert_eq!(
        ran.load(Ordering::Relaxed),
        2,
        "tasks 0 and 1 ran; 2 and 3 did not"
    );
}
