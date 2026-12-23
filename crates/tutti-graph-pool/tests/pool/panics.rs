//! R90: a panic in a task makes the other threads leave and resumes on the caller.

use std::panic::{AssertUnwindSafe, catch_unwind, panic_any};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::rig::{Rig, WORKER_COUNTS, do_busy_work, schedule_with_widths};

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(ToString::to_string))
        .unwrap_or_default()
}

#[test]
fn a_panic_in_a_task_resumes_on_the_caller_and_the_pool_runs_on() {
    let schedule = schedule_with_widths(&[4, 4, 4]);
    for workers in WORKER_COUNTS {
        let mut rig = Rig::new(workers);
        for failing in [0u32, 5, 11] {
            let result = catch_unwind(AssertUnwindSafe(|| {
                rig.pool().for_each(&schedule, |task| {
                    do_busy_work(task.get());
                    assert!(task.get() != failing, "task {} failed", task.get());
                });
            }));
            let payload = result.expect_err("the panic resumes on the caller");
            assert_eq!(panic_message(&*payload), format!("task {failing} failed"));

            // The next call is clean: every task once.
            let times_run: Vec<AtomicU32> = (0..12).map(|_| AtomicU32::new(0)).collect();
            rig.pool().for_each(&schedule, |task| {
                times_run[task.get() as usize].fetch_add(1, Ordering::Relaxed);
            });
            assert!(
                times_run
                    .iter()
                    .all(|count| count.load(Ordering::Relaxed) == 1)
            );
        }
    }
}

#[test]
fn a_panic_ends_the_block_without_running_the_stages_after_it() {
    let schedule = schedule_with_widths(&[1, 1, 1, 1]);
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

/// A panic payload that counts its drops.
struct DropCounter(Arc<AtomicU32>);

impl Drop for DropCounter {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn two_tasks_that_panic_together_free_no_payload_before_the_caller_drops_the_one_it_resumes() {
    // A pool thread must not run a payload's destructor (SPEC R34): the payload of the panic the
    // caller does not resume is forgotten, not dropped.
    let schedule = schedule_with_widths(&[2]);
    let mut rig = Rig::new(1);
    let dropped = Arc::new(AtomicU32::new(0));
    let arrived = [AtomicU32::new(0), AtomicU32::new(0)];
    let result = catch_unwind(AssertUnwindSafe(|| {
        rig.pool().for_each(&schedule, |task| {
            let me = task.get() as usize;
            arrived[me].store(1, Ordering::Release);
            // Both tasks run at once, on two threads, so both panic in the same block. The limit
            // only guards a hang when the worker never joins.
            let limit = Instant::now() + Duration::from_secs(60);
            while arrived[1 - me].load(Ordering::Acquire) == 0 {
                assert!(Instant::now() < limit, "the worker never joined the block");
                std::hint::spin_loop();
            }
            panic_any(DropCounter(Arc::clone(&dropped)));
        });
    }));
    let payload = result.expect_err("a panic resumes on the caller");
    assert_eq!(
        dropped.load(Ordering::SeqCst),
        0,
        "a payload was dropped inside the pool"
    );
    assert!(payload.downcast_ref::<DropCounter>().is_some());
    drop(payload);
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
}
