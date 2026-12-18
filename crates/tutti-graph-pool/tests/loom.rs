//! The loom models of the pool (SPEC 8.3). Each runs the shipped code: the crate's own atomics,
//! mutex and threads are loom's under `--cfg loom`, and the workers are started through the
//! builder's spawn handler as an executor would start them.
//!
//! Run with `cargo --config 'build.rustflags=["--cfg=loom"]' test -p tutti-graph-pool --release
//! --tests` (nextest does not take the cfg from a `--config` before its subcommand). The models
//! cover: one caller with two workers; a worker that misses a block (it arrives in `Finishing` or
//! `Idle`, or after the tasks are taken) and joins the next, which the model asserts happened; a
//! panic on the caller and on a worker; the dispatcher with two stages of two tasks; the wake-up
//! pairing of a block and of shutdown (a worker parked on a stale state is always woken); and
//! shutdown. The model of a worker that leaves at a stage boundary needs the dispatcher alone and
//! lives in `src/dispatch.rs`.
#![cfg(loom)]

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool as StdBool, Ordering as StdOrdering};
use std::time::Duration;

use loom::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use loom::sync::{Arc, Mutex};
use loom::thread::{JoinHandle, ThreadId};
use tutti_graph_pool::testing::StepClock;
use tutti_graph_pool::{Schedule, SpinBudget, TaskId, ThreadPool, ThreadPoolBuilder};

const STEP: Duration = Duration::from_micros(1);

/// The budget of SPEC 8.3 (c) in clock steps: the caller yields at its second empty wait (one step
/// after the wait that starts its timer) and a worker leaves on its third (two steps). The clock
/// is made here, inside the model's closure, so its count is fresh in every execution; it is a std
/// atomic, so reading it is no scheduling point and adds no schedule to explore. A loom build reads
/// the clock at every empty wait.
fn budget() -> SpinBudget {
    SpinBudget::new(StepClock::new(STEP))
        .caller_yield_after(STEP)
        .worker_leave_after(STEP * 2)
}

type Workers = Arc<Mutex<Vec<JoinHandle<()>>>>;

fn pool(workers: usize) -> (ThreadPool, Workers) {
    let handles: Workers = Arc::default();
    let kept = Arc::clone(&handles);
    let pool = ThreadPoolBuilder::new()
        .spin(budget())
        .num_threads(workers)
        .spawn_handler(move |worker| {
            kept.lock()
                .unwrap()
                .push(loom::thread::spawn(move || worker.run()));
            Ok(())
        })
        .build()
        .unwrap();
    (pool, handles)
}

/// Drops the pool, then joins every worker: loom reports a deadlock if a `run` does not return.
fn shut_down(pool: ThreadPool, handles: &Workers) {
    drop(pool);
    for handle in handles.lock().unwrap().drain(..) {
        handle.join().unwrap();
    }
}

fn schedule(widths: &[u32]) -> Schedule {
    let mut next = 0;
    Schedule::new(widths.iter().map(|&width| {
        let stage: Vec<TaskId> = (next..next + width).map(TaskId::new).collect();
        next += width;
        stage
    }))
    .unwrap()
}

fn counters(len: usize) -> Arc<Vec<AtomicU32>> {
    Arc::new((0..len).map(|_| AtomicU32::new(0)).collect())
}

fn silence_panics() {
    std::panic::set_hook(Box::new(|_| {}));
}

/// Each task of the schedule ran once.
fn assert_each_ran_once(runs: &[AtomicU32], calls: u32) {
    for (task, count) in runs.iter().enumerate() {
        assert_eq!(count.load(Ordering::Relaxed), calls, "task {task}");
    }
}

#[test]
fn one_caller_and_two_workers_run_every_task_once_and_none_runs_after_return() {
    static RAN_ON_WORKER: StdBool = StdBool::new(false);
    static RAN_ON_CALLER_ONLY: StdBool = StdBool::new(false);
    loom::model(|| {
        let (mut pool, handles) = pool(2);
        let schedule = schedule(&[2]);
        let runs = counters(2);
        let returned = Arc::new(AtomicBool::new(false));
        let caller = loom::thread::current().id();
        let workers_ran = Arc::new(AtomicU32::new(0));
        pool.for_each(&schedule, |task| {
            assert!(
                !returned.load(Ordering::Acquire),
                "a worker is inside the op after for_each returned"
            );
            if loom::thread::current().id() != caller {
                workers_ran.fetch_add(1, Ordering::Relaxed);
            }
            runs[task.get() as usize].fetch_add(1, Ordering::Relaxed);
        });
        returned.store(true, Ordering::Release);
        assert_each_ran_once(&runs, 1);
        if workers_ran.load(Ordering::Relaxed) > 0 {
            RAN_ON_WORKER.store(true, StdOrdering::Relaxed);
        } else {
            RAN_ON_CALLER_ONLY.store(true, StdOrdering::Relaxed);
        }
        shut_down(pool, &handles);
    });
    // The model reached both a worker that joined and one that did not (it never waits for one).
    assert!(RAN_ON_WORKER.load(StdOrdering::Relaxed));
    assert!(RAN_ON_CALLER_ONLY.load(StdOrdering::Relaxed));
}

/// Two tasks that each wait for the other: the block ends only if a worker joins the caller.
fn rendezvous(arrived: &[AtomicU32], task: TaskId) {
    let me = task.get() as usize;
    arrived[me].store(1, Ordering::Release);
    while arrived[1 - me].load(Ordering::Acquire) == 0 {
        loom::thread::yield_now();
    }
}

/// The wake-up pairing of `ThreadBuilder::run` and `for_each`: the worker publishes its thread,
/// fences and reads the state; the caller stores `Running`, fences and reads the worker's thread.
/// One of them sees the other, so a worker that has parked on a stale `Idle` is always unparked.
/// Without either `SeqCst` fence both can read the old value: the worker parks for good, the
/// caller's task waits for it, and the model does not finish.
#[test]
fn a_worker_that_registered_before_the_block_joins_it() {
    loom::model(|| {
        let (mut pool, handles) = pool(1);
        let arrived = counters(2);
        pool.for_each(&schedule(&[2]), |task| rendezvous(&arrived, task));
        shut_down(pool, &handles);
    });
}

/// The same pairing in `Drop`: a worker that has parked on a stale state is unparked, or sees
/// `Stopped`. Without the caller's fence a worker can park for good and the join deadlocks.
#[test]
fn a_worker_that_registered_before_the_drop_returns() {
    loom::model(|| {
        let (pool, handles) = pool(1);
        shut_down(pool, &handles);
    });
}

/// A worker that missed the first block (it arrived after the block's tasks were taken, or after
/// the latch moved to `Finishing` or `Idle`) takes part in the next one, and its tasks of the
/// second block run before `for_each` returns. The model reaches that case, which the final
/// assertion needs.
#[test]
fn a_late_worker_arrives_in_finishing_or_idle_and_joins_the_next_block() {
    static JOINED_ONLY_THE_SECOND: StdBool = StdBool::new(false);
    static JOINED_THE_FIRST: StdBool = StdBool::new(false);
    loom::model(|| {
        let (mut pool, handles) = pool(1);
        let schedule = schedule(&[2, 1]);
        let runs = counters(3);
        let returned = Arc::new(AtomicBool::new(false));
        let caller = loom::thread::current().id();
        let on_worker = [AtomicBool::new(false), AtomicBool::new(false)];
        for call in 1..=2 {
            pool.for_each(&schedule, |task| {
                assert!(!returned.load(Ordering::Acquire));
                if loom::thread::current().id() != caller {
                    on_worker[call as usize - 1].store(true, Ordering::Relaxed);
                }
                runs[task.get() as usize].fetch_add(1, Ordering::Relaxed);
            });
            assert_each_ran_once(&runs, call);
        }
        returned.store(true, Ordering::Release);
        let (first, second) = (
            on_worker[0].load(Ordering::Relaxed),
            on_worker[1].load(Ordering::Relaxed),
        );
        if first {
            JOINED_THE_FIRST.store(true, StdOrdering::Relaxed);
        }
        if !first && second {
            JOINED_ONLY_THE_SECOND.store(true, StdOrdering::Relaxed);
        }
        shut_down(pool, &handles);
    });
    assert!(
        JOINED_THE_FIRST.load(StdOrdering::Relaxed),
        "no execution had the worker take part in the first block"
    );
    assert!(
        JOINED_ONLY_THE_SECOND.load(StdOrdering::Relaxed),
        "no execution had a worker miss the first block and join the second"
    );
}

#[test]
fn with_no_worker_the_caller_runs_the_tasks_in_schedule_order() {
    loom::model(|| {
        let (mut pool, handles) = pool(0);
        let order = Arc::new(Mutex::new(Vec::new()));
        pool.for_each(&schedule(&[2, 2, 1]), |task| {
            order.lock().unwrap().push(task.get());
        });
        assert_eq!(*order.lock().unwrap(), [0, 1, 2, 3, 4]);
        shut_down(pool, &handles);
    });
}

#[test]
fn two_stages_of_two_tasks_run_once_and_a_task_sees_every_write_of_the_earlier_stage() {
    loom::model(|| {
        let (mut pool, handles) = pool(1);
        let schedule = schedule(&[2, 2]);
        let runs = counters(4);
        let written = counters(2);
        let started = counters(4);
        pool.for_each(&schedule, |task| {
            started[task.get() as usize].fetch_add(1, Ordering::Relaxed);
            if task.get() < 2 {
                written[task.get() as usize].store(1, Ordering::Relaxed);
            } else {
                // Relaxed loads see the stage-0 writes only through the pool's ordering.
                for cell in written.iter() {
                    assert_eq!(
                        cell.load(Ordering::Relaxed),
                        1,
                        "a stage-0 write is missing"
                    );
                }
            }
            runs[task.get() as usize].fetch_add(1, Ordering::Relaxed);
        });
        assert_each_ran_once(&runs, 1);
        assert_each_ran_once(&started, 1);
        shut_down(pool, &handles);
    });
}

#[test]
fn a_panic_in_a_task_resumes_on_the_caller_and_every_thread_leaves() {
    silence_panics();
    static ON_CALLER: StdBool = StdBool::new(false);
    static ON_WORKER: StdBool = StdBool::new(false);
    loom::model(|| {
        let (mut pool, handles) = pool(1);
        let schedule = schedule(&[2, 2]);
        let runs = counters(4);
        let caller: ThreadId = loom::thread::current().id();
        let panicked_on_caller = Arc::new(AtomicBool::new(false));
        let result = catch_unwind(AssertUnwindSafe(|| {
            pool.for_each(&schedule, |task| {
                runs[task.get() as usize].fetch_add(1, Ordering::Relaxed);
                if task.get() == 0 {
                    panicked_on_caller
                        .store(loom::thread::current().id() == caller, Ordering::Relaxed);
                    panic!("task zero");
                }
            });
        }));
        let payload = result.expect_err("the panic resumes on the caller");
        assert_eq!(payload.downcast_ref::<&str>(), Some(&"task zero"));
        // Stage 1 never opens: task 0 never finished.
        assert_eq!(runs[2].load(Ordering::Relaxed), 0);
        assert_eq!(runs[3].load(Ordering::Relaxed), 0);
        if panicked_on_caller.load(Ordering::Relaxed) {
            ON_CALLER.store(true, StdOrdering::Relaxed);
        } else {
            ON_WORKER.store(true, StdOrdering::Relaxed);
        }

        // The pool runs the next block clean.
        let clean = counters(4);
        pool.for_each(&schedule, |task| {
            clean[task.get() as usize].fetch_add(1, Ordering::Relaxed);
        });
        assert_each_ran_once(&clean, 1);
        shut_down(pool, &handles);
    });
    assert!(
        ON_CALLER.load(StdOrdering::Relaxed),
        "the panic was never on the caller"
    );
    assert!(
        ON_WORKER.load(StdOrdering::Relaxed),
        "the panic was never on a worker"
    );
}

/// Both tasks panic in one block, on two threads: one payload resumes on the caller, the other is
/// forgotten, and the panic slot is written once and read after the latch (loom checks the cell).
#[test]
fn two_tasks_that_panic_together_resume_one_payload_on_the_caller() {
    silence_panics();
    loom::model(|| {
        let (mut pool, handles) = pool(1);
        let arrived = counters(2);
        let result = catch_unwind(AssertUnwindSafe(|| {
            pool.for_each(&schedule(&[2]), |task| {
                rendezvous(&arrived, task);
                panic!("task {}", task.get());
            });
        }));
        let payload = result.expect_err("a panic resumes on the caller");
        let text = payload
            .downcast_ref::<String>()
            .expect("the payload of a formatted panic is a String");
        assert!(text == "task 0" || text == "task 1", "{text}");
        shut_down(pool, &handles);
    });
}

#[test]
fn a_panic_in_a_later_stage_ends_the_block_for_every_thread() {
    silence_panics();
    loom::model(|| {
        let (mut pool, handles) = pool(1);
        let schedule = schedule(&[1, 2]);
        let runs = counters(3);
        let result = catch_unwind(AssertUnwindSafe(|| {
            pool.for_each(&schedule, |task| {
                runs[task.get() as usize].fetch_add(1, Ordering::Relaxed);
                assert!(task.get() != 1, "task one");
            });
        }));
        assert!(result.is_err());
        assert_eq!(runs[0].load(Ordering::Relaxed), 1);
        assert_eq!(runs[1].load(Ordering::Relaxed), 1);
        assert!(runs[2].load(Ordering::Relaxed) <= 1);
        shut_down(pool, &handles);
    });
}

#[test]
fn dropping_the_pool_returns_every_workers_run_whether_or_not_it_started() {
    loom::model(|| {
        let (pool, handles) = pool(2);
        shut_down(pool, &handles);
    });
}

#[test]
fn dropping_the_pool_after_a_block_returns_every_workers_run() {
    loom::model(|| {
        let (mut pool, handles) = pool(2);
        let runs = counters(2);
        pool.for_each(&schedule(&[2]), |task| {
            runs[task.get() as usize].fetch_add(1, Ordering::Relaxed);
        });
        assert_each_ran_once(&runs, 1);
        shut_down(pool, &handles);
    });
}
