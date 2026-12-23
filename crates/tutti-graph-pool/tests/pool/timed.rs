//! A pool with a timed budget, read from a clock the caller of the builder supplies: every task
//! still runs once per call, and the clock is the one that was passed in.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use tutti_graph_pool::SpinBudget;
use tutti_graph_pool::testing::StepClock;

use crate::rig::{Rig, do_busy_work, schedule_with_widths};

#[test]
fn a_pool_with_a_timed_budget_runs_every_task_once_per_call() {
    let clock = StepClock::new(Duration::from_micros(1));
    let budget = SpinBudget::new(clock.clone())
        .caller_yield_after(Duration::from_micros(50))
        .worker_leave_after(Duration::from_micros(5));
    let schedule = schedule_with_widths(&[1, 6, 1, 6, 2]);
    let mut rig = Rig::with_spin_budget(3, budget);
    let times_run: Vec<AtomicU32> = (0..schedule.len()).map(|_| AtomicU32::new(0)).collect();
    for call in 0..200 {
        rig.pool().for_each(&schedule, |task| {
            do_busy_work(task.get() ^ call);
            times_run[task.get() as usize].fetch_add(1, Ordering::Relaxed);
        });
        for (task, count) in times_run.iter().enumerate() {
            assert_eq!(
                count.swap(0, Ordering::Relaxed),
                1,
                "task {task}, call {call}"
            );
        }
    }
    assert!(clock.reads() > 0, "the budget's own clock was never read");
}
