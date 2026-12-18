use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use tutti_graph_pool::testing::step_budget;
use tutti_graph_pool::{Schedule, TaskId, ThreadPoolBuilder};

use crate::{COUNTED, WINDOW, opt_in};

fn schedule() -> Schedule {
    let widths = [4u32, 1, 8, 2, 6];
    let mut next = 0;
    Schedule::new(widths.iter().map(|&width| {
        let stage: Vec<TaskId> = (next..next + width).map(TaskId::new).collect();
        next += width;
        stage
    }))
    .unwrap()
}

#[test]
fn for_each_allocates_and_frees_nothing_on_the_caller_or_the_workers() {
    for workers in [0usize, 1, 3] {
        let handles = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&handles);
        let mut pool = ThreadPoolBuilder::new()
            .spin(step_budget())
            .num_threads(workers)
            .spawn_handler(move |worker| {
                let handle = std::thread::Builder::new()
                    .name(worker.name())
                    .spawn(move || {
                        opt_in();
                        worker.run();
                    })?;
                kept.lock().unwrap().push(handle);
                Ok(())
            })
            .build()
            .unwrap();
        let schedule = schedule();
        let runs: Vec<AtomicU32> = (0..schedule.len()).map(|_| AtomicU32::new(0)).collect();

        // A call before the window lets every worker publish itself and park once.
        pool.for_each(&schedule, |_| {});
        opt_in();
        COUNTED.store(0, Ordering::Relaxed);
        WINDOW.store(true, Ordering::Relaxed);
        for _ in 0..500 {
            pool.for_each(&schedule, |task| {
                runs[task.get() as usize].fetch_add(1, Ordering::Relaxed);
            });
        }
        WINDOW.store(false, Ordering::Relaxed);

        assert_eq!(
            COUNTED.load(Ordering::Relaxed),
            0,
            "allocations or frees on the caller or a worker at {workers} workers"
        );
        assert!(
            runs.iter()
                .all(|count| count.load(Ordering::Relaxed) == 500)
        );
        drop(pool);
        for handle in handles.lock().unwrap().drain(..) {
            handle.join().unwrap();
        }
    }
}

#[test]
fn the_counting_allocator_sees_an_allocation_on_an_opted_in_thread() {
    // The gate can fail: an allocation in the window is counted.
    opt_in();
    COUNTED.store(0, Ordering::Relaxed);
    WINDOW.store(true, Ordering::Relaxed);
    let boxed = std::hint::black_box(Box::new(7u64));
    WINDOW.store(false, Ordering::Relaxed);
    drop(boxed);
    assert!(COUNTED.load(Ordering::Relaxed) >= 1);
}
