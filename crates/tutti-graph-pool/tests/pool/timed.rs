//! A pool with a timed budget, read from a clock the caller of the builder supplies: every task
//! still runs once per call, and the clock is the one that was passed in.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use tutti_graph_pool::{SpinBudget, TimedBudget};

use crate::rig::{Rig, busy, schedule_of};

#[test]
fn a_pool_with_a_timed_budget_runs_every_task_once_per_call() {
    let origin = Instant::now();
    let clock_reads = std::sync::Arc::new(AtomicU32::new(0));
    let reads = std::sync::Arc::clone(&clock_reads);
    let budget = TimedBudget::new(move || {
        reads.fetch_add(1, Ordering::Relaxed);
        origin.elapsed()
    })
    .caller_yield_after(Duration::from_micros(50))
    .worker_leave_after(Duration::from_micros(5));
    let schedule = schedule_of(&[1, 6, 1, 6, 2]);
    let mut rig = Rig::with_spin(3, SpinBudget::from(budget));
    let runs: Vec<AtomicU32> = (0..schedule.len()).map(|_| AtomicU32::new(0)).collect();
    for call in 0..200 {
        rig.pool().for_each(&schedule, |task| {
            busy(task.get() ^ call);
            runs[task.get() as usize].fetch_add(1, Ordering::Relaxed);
        });
        for (task, count) in runs.iter().enumerate() {
            assert_eq!(
                count.swap(0, Ordering::Relaxed),
                1,
                "task {task}, call {call}"
            );
        }
    }
    assert!(
        clock_reads.load(Ordering::Relaxed) > 0,
        "the budget's own clock was never read"
    );
}
