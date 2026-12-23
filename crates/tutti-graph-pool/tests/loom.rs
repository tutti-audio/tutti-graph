//! The loom models of the pool (SPEC 8.3). Each runs the shipped code: the crate's own atomics,
//! mutex and threads are loom's under `--cfg loom`, and the workers are started through the
//! builder's spawn handler as an executor would start them.
//!
//! Run with `cargo --config 'build.rustflags=["--cfg=loom"]' test -p tutti-graph-pool --release
//! --tests` (nextest does not take the cfg from a `--config` before its subcommand). The models
//! cover: one caller with two workers; a worker that misses a block (it arrives in `Finishing` or
//! `Idle`, or after the tasks are taken) and joins the next, which the model asserts happened; a
//! panic on the caller and on a worker; two stages of two tasks; the wake-up pairing of a block,
//! of a push and of shutdown (a worker asleep on a stale state is always woken); and shutdown.
//! The models of the counter protocol and of the ready queue need no pool and live in
//! `src/dispatch.rs` and `src/queue.rs`. The last models are of the exclusive cell. The claims of a
//! shared buffer are `tutti-graph-memory`'s, with its own models.
#![cfg(loom)]

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool as StdBool, Ordering as StdOrdering};
use std::time::Duration;

use loom::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use loom::sync::{Arc, Mutex};
use loom::thread::{JoinHandle, ThreadId};
use tutti_graph_pool::testing::{StepClock, staged_schedule};
use tutti_graph_pool::{
    Schedule, ScheduledTask, SpinBudget, TaskIndex, ThreadPool, ThreadPoolBuilder,
};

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

/// Runs `model` with at most `preemptions` preemptions. The pool's models are bounded because a
/// worker's spin, sleep and wake-up add schedule points to every task: a bound of 1 reaches the
/// interleavings of one worker's join, wait and wake-up against the caller's; 2 is used where the
/// model is small enough to afford it.
fn check_bounded(preemptions: usize, model: impl Fn() + Sync + Send + 'static) {
    let mut builder = loom::model::Builder::new();
    builder.preemption_bound = Some(preemptions);
    builder.check(model);
}

type Workers = Arc<Mutex<Vec<JoinHandle<()>>>>;

fn pool(workers: usize) -> (ThreadPool, Workers) {
    let handles: Workers = Arc::default();
    let kept = Arc::clone(&handles);
    let pool = ThreadPoolBuilder::new()
        .spin_budget(budget())
        .workers(workers)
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
    staged_schedule(widths.iter().map(|&width| width as usize))
}

fn counters(len: usize) -> Arc<Vec<AtomicU32>> {
    Arc::new((0..len).map(|_| AtomicU32::new(0)).collect())
}

fn silence_panics() {
    std::panic::set_hook(Box::new(|_| {}));
}

/// Each task of the schedule ran once.
fn assert_each_ran_once(times_run: &[AtomicU32], calls: u32) {
    for (task, count) in times_run.iter().enumerate() {
        assert_eq!(count.load(Ordering::Relaxed), calls, "task {task}");
    }
}

#[test]
fn one_caller_and_two_workers_run_every_task_once_and_none_runs_after_return() {
    static RAN_ON_WORKER: StdBool = StdBool::new(false);
    static RAN_ON_CALLER_ONLY: StdBool = StdBool::new(false);
    check_bounded(1, || {
        let (mut pool, handles) = pool(2);
        let schedule = schedule(&[2]);
        let times_run = counters(2);
        let returned = Arc::new(AtomicBool::new(false));
        let caller = loom::thread::current().id();
        let workers_ran = Arc::new(AtomicU32::new(0));
        pool.for_each(&schedule, |task| {
            assert!(
                !returned.load(Ordering::Acquire),
                "a worker is inside the work after for_each returned"
            );
            if loom::thread::current().id() != caller {
                workers_ran.fetch_add(1, Ordering::Relaxed);
            }
            times_run[task.get() as usize].fetch_add(1, Ordering::Relaxed);
        });
        returned.store(true, Ordering::Release);
        assert_each_ran_once(&times_run, 1);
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

/// A task is handed the local value of the thread that runs it: one caller and a worker that may join run two
/// tasks, each adds to its local with no atomic, and the caller reads every local after the block. A local used by two
/// threads at once fails the model, and so does a local that a thread leaves without the caller seeing its writes.
#[test]
fn a_task_uses_the_local_of_its_own_thread_and_the_caller_sees_every_write_after_the_block() {
    check_bounded(1, || {
        let (mut pool, handles) = pool(1);
        let schedule = schedule(&[2]);
        let mut per_thread = pool.per_thread(|| 0u32);
        pool.for_each_with_thread(&schedule, &mut per_thread, |local, _| *local += 1);
        assert_eq!(per_thread.iter_mut().map(|local| *local).sum::<u32>(), 2);
        shut_down(pool, &handles);
    });
}

/// Two tasks that each wait for the other: the block ends only if a worker joins the caller.
fn rendezvous(arrived: &[AtomicU32], task: TaskIndex) {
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
    check_bounded(2, || {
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
    check_bounded(2, || {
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
    check_bounded(1, || {
        let (mut pool, handles) = pool(1);
        let schedule = schedule(&[2, 1]);
        let times_run = counters(3);
        let returned = Arc::new(AtomicBool::new(false));
        let caller = loom::thread::current().id();
        let on_worker = [AtomicBool::new(false), AtomicBool::new(false)];
        for call in 1..=2 {
            pool.for_each(&schedule, |task| {
                assert!(!returned.load(Ordering::Acquire));
                if loom::thread::current().id() != caller {
                    on_worker[call as usize - 1].store(true, Ordering::Relaxed);
                }
                times_run[task.get() as usize].fetch_add(1, Ordering::Relaxed);
            });
            assert_each_ran_once(&times_run, call);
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
fn with_no_worker_the_caller_runs_every_task_in_dependency_order() {
    check_bounded(2, || {
        let (mut pool, handles) = pool(0);
        let order = Arc::new(Mutex::new(Vec::new()));
        pool.for_each(&schedule(&[2, 2, 1]), |task| {
            order.lock().unwrap().push(task.get());
        });
        let order = order.lock().unwrap();
        let mut sorted = order.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, [0, 1, 2, 3, 4]);
        assert_eq!(order[4], 4, "the last stage runs last");
        assert!(order[..2].iter().all(|&task| task < 2));
        shut_down(pool, &handles);
    });
}

/// A worker that sleeps because no task is ready is woken by the push of one. Task 0 makes tasks 1
/// and 2 ready; they wait for each other, so the block ends only if the worker takes one. The caller
/// continues with one and queues the other, and its wake-up pairs with the worker's sleep: with a
/// fence of either weakened the worker can sleep for good and the model deadlocks.
#[test]
fn a_sleeping_worker_is_woken_by_a_push() {
    check_bounded(2, || {
        let (mut pool, handles) = pool(1);
        let fan_out = Schedule::from_successors([
            ScheduledTask {
                priority: 0,
                successors: vec![TaskIndex::new(1), TaskIndex::new(2)],
            },
            ScheduledTask {
                priority: 0,
                successors: vec![],
            },
            ScheduledTask {
                priority: 0,
                successors: vec![],
            },
        ])
        .unwrap();
        let arrived = counters(3);
        pool.for_each(&fan_out, |task| {
            if task.get() > 0 {
                rendezvous(&arrived[1..], TaskIndex::new(task.get() - 1));
            }
        });
        shut_down(pool, &handles);
    });
}

#[test]
fn two_stages_of_two_tasks_run_once_and_a_task_sees_every_write_of_the_earlier_stage() {
    check_bounded(2, || {
        let (mut pool, handles) = pool(1);
        let schedule = schedule(&[2, 2]);
        let times_run = counters(4);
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
            times_run[task.get() as usize].fetch_add(1, Ordering::Relaxed);
        });
        assert_each_ran_once(&times_run, 1);
        assert_each_ran_once(&started, 1);
        shut_down(pool, &handles);
    });
}

#[test]
fn a_panic_in_a_task_resumes_on_the_caller_and_every_thread_leaves() {
    silence_panics();
    static ON_CALLER: StdBool = StdBool::new(false);
    static ON_WORKER: StdBool = StdBool::new(false);
    check_bounded(1, || {
        let (mut pool, handles) = pool(1);
        let schedule = schedule(&[2, 2]);
        let times_run = counters(4);
        let caller: ThreadId = loom::thread::current().id();
        let panicked_on_caller = Arc::new(AtomicBool::new(false));
        let result = catch_unwind(AssertUnwindSafe(|| {
            pool.for_each(&schedule, |task| {
                times_run[task.get() as usize].fetch_add(1, Ordering::Relaxed);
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
        assert_eq!(times_run[2].load(Ordering::Relaxed), 0);
        assert_eq!(times_run[3].load(Ordering::Relaxed), 0);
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
    check_bounded(1, || {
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
    check_bounded(2, || {
        let (mut pool, handles) = pool(1);
        let schedule = schedule(&[1, 2]);
        let times_run = counters(3);
        let result = catch_unwind(AssertUnwindSafe(|| {
            pool.for_each(&schedule, |task| {
                times_run[task.get() as usize].fetch_add(1, Ordering::Relaxed);
                assert!(task.get() != 1, "task one");
            });
        }));
        assert!(result.is_err());
        assert_eq!(times_run[0].load(Ordering::Relaxed), 1);
        assert_eq!(times_run[1].load(Ordering::Relaxed), 1);
        assert!(times_run[2].load(Ordering::Relaxed) <= 1);
        shut_down(pool, &handles);
    });
}

#[test]
fn dropping_the_pool_returns_every_worker_from_run_whether_or_not_it_started() {
    check_bounded(1, || {
        let (pool, handles) = pool(2);
        shut_down(pool, &handles);
    });
}

#[test]
fn dropping_the_pool_after_a_block_returns_every_worker_from_run() {
    check_bounded(1, || {
        let (mut pool, handles) = pool(2);
        let times_run = counters(2);
        pool.for_each(&schedule(&[2]), |task| {
            times_run[task.get() as usize].fetch_add(1, Ordering::Relaxed);
        });
        assert_each_ran_once(&times_run, 1);
        shut_down(pool, &handles);
    });
}

/// The cell of a node's processor: two participants try it, the one that gets it writes, and a later guard
/// sees every earlier write. Loom's `UnsafeCell` fails the model if the guard's release and the next
/// entry's acquire do not order the two accesses.
#[test]
fn two_participants_never_use_the_cell_at_once_and_a_guard_sees_the_last_ones_writes() {
    loom::model(|| {
        let cell = Arc::new(tutti_graph_pool::ExclusiveCell::new(0u32));
        let entered = Arc::new(AtomicU32::new(0));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let (cell, entered) = (Arc::clone(&cell), Arc::clone(&entered));
                loom::thread::spawn(move || {
                    if let Some(mut guard) = cell.try_lock() {
                        *guard += 1;
                        entered.fetch_add(1, Ordering::Relaxed);
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        // Whoever entered added one, in a state the earlier guard left; neither lost the other's write.
        let mut guard = cell.lock();
        assert_eq!(*guard, entered.load(Ordering::Relaxed));
        *guard += 1;
    });
}

/// A conflicting entry panics with the named message, and never waits.
#[test]
fn an_entry_while_another_participant_is_inside_panics_by_name() {
    loom::model(|| {
        let cell = Arc::new(tutti_graph_pool::ExclusiveCell::new(0u32));
        let guard = cell.lock();
        let other = Arc::clone(&cell);
        let caught = loom::thread::spawn(move || {
            std::panic::catch_unwind(AssertUnwindSafe(|| drop(other.lock()))).is_err()
        });
        assert!(caught.join().unwrap(), "a conflicting entry panics");
        drop(guard);
        drop(cell.lock());
    });
}
