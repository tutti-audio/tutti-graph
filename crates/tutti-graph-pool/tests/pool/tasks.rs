//! R90: every task runs exactly once per call, whatever the number of workers.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use tutti_graph_pool::Schedule;
use tutti_graph_pool::testing::step_budget;

use crate::rig::{Rig, WORKER_COUNTS, do_busy_work, schedule_with_widths};

#[test]
fn every_task_runs_exactly_once_per_call() {
    let schedule = schedule_with_widths(&[1, 8, 3, 16, 2, 5, 1]);
    for workers in WORKER_COUNTS {
        let mut rig = Rig::new(workers);
        let times_run: Vec<AtomicU32> = (0..schedule.len()).map(|_| AtomicU32::new(0)).collect();
        for call in 0..300 {
            rig.pool().for_each(&schedule, |task| {
                do_busy_work(task.get() ^ call);
                times_run[task.get() as usize].fetch_add(1, Ordering::Relaxed);
            });
            for (task, count) in times_run.iter().enumerate() {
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
fn with_no_worker_the_caller_runs_every_task_on_its_own_thread_in_dependency_order() {
    let widths = [3u32, 1, 4, 1, 5];
    let schedule = schedule_with_widths(&widths);
    let stage_of: Vec<usize> = widths
        .iter()
        .enumerate()
        .flat_map(|(stage, &width)| std::iter::repeat_n(stage, width as usize))
        .collect();
    let mut rig = Rig::new(0);
    let caller = std::thread::current().id();
    let seen = Mutex::new(Vec::new());
    rig.pool().for_each(&schedule, |task| {
        assert_eq!(std::thread::current().id(), caller);
        seen.lock().unwrap().push(task.get());
    });
    let seen = seen.into_inner().unwrap();
    let mut sorted = seen.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, (0..14).collect::<Vec<_>>(), "every task once");
    assert!(
        seen.windows(2)
            .all(|pair| stage_of[pair[0] as usize] <= stage_of[pair[1] as usize]),
        "a task ran before an earlier stage finished: {seen:?}"
    );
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
        .spin_budget(step_budget())
        .workers(4)
        .spawn_handler(move |worker| {
            sink.lock().unwrap().push(worker);
            Ok(())
        })
        .build()
        .unwrap();
    let schedule = schedule_with_widths(&[4, 4, 1]);
    let times_run: Vec<AtomicU32> = (0..9).map(|_| AtomicU32::new(0)).collect();
    pool.for_each(&schedule, |task| {
        times_run[task.get() as usize].fetch_add(1, Ordering::Relaxed);
    });
    assert!(
        times_run
            .iter()
            .all(|count| count.load(Ordering::Relaxed) == 1)
    );
}

#[test]
fn workers_started_between_calls_join_later_calls() {
    let schedule = schedule_with_widths(&[6, 6, 6]);
    let kept = std::sync::Arc::new(Mutex::new(Vec::new()));
    let sink = std::sync::Arc::clone(&kept);
    let mut pool = tutti_graph_pool::ThreadPoolBuilder::new()
        .spin_budget(step_budget())
        .workers(2)
        .spawn_handler(move |worker| {
            sink.lock().unwrap().push(worker);
            Ok(())
        })
        .build()
        .unwrap();
    let times_run: Vec<AtomicU32> = (0..18).map(|_| AtomicU32::new(0)).collect();
    pool.for_each(&schedule, |task| {
        times_run[task.get() as usize].fetch_add(1, Ordering::Relaxed);
    });
    let threads: Vec<_> = kept
        .lock()
        .unwrap()
        .drain(..)
        .map(|worker| std::thread::spawn(move || worker.run()))
        .collect();
    for _ in 0..50 {
        pool.for_each(&schedule, |task| {
            do_busy_work(task.get());
            times_run[task.get() as usize].fetch_add(1, Ordering::Relaxed);
        });
    }
    assert!(
        times_run
            .iter()
            .all(|count| count.load(Ordering::Relaxed) == 51)
    );
    drop(pool);
    for thread in threads {
        thread.join().unwrap();
    }
}

/// A task gets the local value of the thread that runs it: every value is used by one thread only, and every task is
/// recorded once, whatever the number of workers.
#[test]
fn a_task_gets_the_local_of_the_thread_that_runs_it() {
    let schedule = schedule_with_widths(&[1, 8, 3, 16, 2, 5, 1]);
    for workers in WORKER_COUNTS {
        let mut rig = Rig::new(workers);
        let mut per_thread = rig
            .pool()
            .per_thread(Vec::<(std::thread::ThreadId, u32)>::new);
        for call in 0..100 {
            rig.pool()
                .for_each_with_thread(&schedule, &mut per_thread, |local, task| {
                    do_busy_work(task.get() ^ call);
                    local.push((std::thread::current().id(), task.get()));
                });
        }
        let mut tasks = Vec::new();
        for local in per_thread.iter_mut() {
            let threads: std::collections::HashSet<_> = local.iter().map(|(id, _)| *id).collect();
            assert!(
                threads.len() <= 1,
                "a local was used by {} threads",
                threads.len()
            );
            tasks.extend(local.drain(..).map(|(_, task)| task));
        }
        tasks.sort_unstable();
        let expected: Vec<u32> = (0..schedule.len() as u32)
            .flat_map(|task| std::iter::repeat_n(task, 100))
            .collect();
        assert_eq!(tasks, expected, "{workers} workers");
    }
}
