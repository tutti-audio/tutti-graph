//! R90: every task runs exactly once per call, whatever the number of workers.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use tutti_graph_pool::testing::step_budget;
use tutti_graph_pool::{Schedule, TaskId};

use crate::rig::{Rig, WORKER_COUNTS, busy, schedule_of};

#[test]
fn every_task_runs_exactly_once_per_call() {
    let schedule = schedule_of(&[1, 8, 3, 16, 2, 5, 1]);
    for workers in WORKER_COUNTS {
        let mut rig = Rig::new(workers);
        let runs: Vec<AtomicU32> = (0..schedule.len()).map(|_| AtomicU32::new(0)).collect();
        for call in 0..300 {
            rig.pool().for_each(&schedule, |task| {
                busy(task.get() ^ call);
                runs[task.get() as usize].fetch_add(1, Ordering::Relaxed);
            });
            for (task, count) in runs.iter().enumerate() {
                assert_eq!(
                    count.swap(0, Ordering::Relaxed),
                    1,
                    "task {task} at {workers} workers, call {call}"
                );
            }
        }
    }
}

#[test]
fn a_task_id_is_handed_to_the_closure_as_listed() {
    // The listed order is the order of `tasks`, not the numeric order of the ids.
    let schedule = Schedule::new([
        [TaskId::new(40), TaskId::new(7)],
        [TaskId::new(3), TaskId::new(99)],
    ])
    .unwrap();
    let mut rig = Rig::new(0);
    let seen = Mutex::new(Vec::new());
    rig.pool()
        .for_each(&schedule, |task| seen.lock().unwrap().push(task.get()));
    assert_eq!(seen.into_inner().unwrap(), [40, 7, 3, 99]);
}

#[test]
fn with_no_worker_the_caller_runs_the_tasks_in_schedule_order_on_its_own_thread() {
    let schedule = schedule_of(&[3, 1, 4, 1, 5]);
    let mut rig = Rig::new(0);
    let caller = std::thread::current().id();
    let seen = Mutex::new(Vec::new());
    rig.pool().for_each(&schedule, |task| {
        assert_eq!(std::thread::current().id(), caller);
        seen.lock().unwrap().push(task.get());
    });
    assert_eq!(seen.into_inner().unwrap(), (0..14).collect::<Vec<_>>());
}

#[test]
fn an_empty_schedule_runs_nothing() {
    let mut rig = Rig::new(2);
    rig.pool()
        .for_each(&Schedule::default(), |_| panic!("no task to run"));
}

#[test]
fn a_pool_with_workers_that_never_started_still_runs_every_task() {
    // The handler takes the workers and never runs them: the absent-worker case of the model.
    let kept = std::sync::Arc::new(Mutex::new(Vec::new()));
    let sink = std::sync::Arc::clone(&kept);
    let mut pool = tutti_graph_pool::ThreadPoolBuilder::new()
        .spin(step_budget())
        .num_threads(4)
        .spawn_handler(move |worker| {
            sink.lock().unwrap().push(worker);
            Ok(())
        })
        .build()
        .unwrap();
    let schedule = schedule_of(&[4, 4, 1]);
    let runs: Vec<AtomicU32> = (0..9).map(|_| AtomicU32::new(0)).collect();
    pool.for_each(&schedule, |task| {
        runs[task.get() as usize].fetch_add(1, Ordering::Relaxed);
    });
    assert!(runs.iter().all(|count| count.load(Ordering::Relaxed) == 1));
}

#[test]
fn workers_started_between_calls_join_later_calls() {
    let schedule = schedule_of(&[6, 6, 6]);
    let kept = std::sync::Arc::new(Mutex::new(Vec::new()));
    let sink = std::sync::Arc::clone(&kept);
    let mut pool = tutti_graph_pool::ThreadPoolBuilder::new()
        .spin(step_budget())
        .num_threads(2)
        .spawn_handler(move |worker| {
            sink.lock().unwrap().push(worker);
            Ok(())
        })
        .build()
        .unwrap();
    let runs: Vec<AtomicU32> = (0..18).map(|_| AtomicU32::new(0)).collect();
    pool.for_each(&schedule, |task| {
        runs[task.get() as usize].fetch_add(1, Ordering::Relaxed);
    });
    let threads: Vec<_> = kept
        .lock()
        .unwrap()
        .drain(..)
        .map(|worker| std::thread::spawn(move || worker.run()))
        .collect();
    for _ in 0..50 {
        pool.for_each(&schedule, |task| {
            busy(task.get());
            runs[task.get() as usize].fetch_add(1, Ordering::Relaxed);
        });
    }
    assert!(runs.iter().all(|count| count.load(Ordering::Relaxed) == 51));
    drop(pool);
    for thread in threads {
        thread.join().unwrap();
    }
}
