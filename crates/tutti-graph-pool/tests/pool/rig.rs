//! A pool whose workers run on std threads the rig owns.

use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use tutti_graph_pool::testing::step_budget;
use tutti_graph_pool::{Schedule, SpinBudget, TaskId, ThreadPool, ThreadPoolBuilder};

/// The worker counts every property runs at: none, one, an odd few, and more than the schedules
/// are wide.
pub(crate) const WORKER_COUNTS: [usize; 4] = [0, 1, 3, 7];

/// A pool and the threads that run its workers. Dropping the rig stops the pool and joins them.
pub(crate) struct Rig {
    pub(crate) pool: Option<ThreadPool>,
    handles: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl Rig {
    pub(crate) fn new(workers: usize) -> Self {
        Self::with_spin(workers, step_budget())
    }

    pub(crate) fn with_spin(workers: usize, spin: SpinBudget) -> Self {
        let handles = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&handles);
        let pool = ThreadPoolBuilder::new()
            .spin(spin)
            .num_threads(workers)
            .spawn_handler(move |worker| {
                let handle = std::thread::Builder::new()
                    .name(worker.name())
                    .spawn(move || worker.run())?;
                kept.lock().unwrap().push(handle);
                Ok(())
            })
            .build()
            .unwrap();
        Self {
            pool: Some(pool),
            handles,
        }
    }

    pub(crate) fn pool(&mut self) -> &mut ThreadPool {
        self.pool.as_mut().unwrap()
    }

    /// Drops the pool and joins every worker thread: each worker's `run` must have returned.
    pub(crate) fn shutdown(&mut self) {
        self.pool = None;
        let handles: Vec<_> = self.handles.lock().unwrap().drain(..).collect();
        for handle in handles {
            handle.join().unwrap();
        }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// A schedule of stages of the given widths, tasks numbered in schedule order.
pub(crate) fn schedule_of(widths: &[u32]) -> Schedule {
    let mut next = 0;
    let stages: Vec<Vec<TaskId>> = widths
        .iter()
        .map(|&width| {
            let stage: Vec<TaskId> = (next..next + width).map(TaskId::new).collect();
            next += width;
            stage
        })
        .collect();
    Schedule::new(stages).unwrap()
}

/// Work that takes a task-dependent number of steps, so tasks overlap in different orders.
pub(crate) fn busy(seed: u32) {
    let steps = 50 + (seed.wrapping_mul(2_654_435_761) >> 24) * 8;
    for _ in 0..steps {
        std::hint::black_box(seed);
        std::hint::spin_loop();
    }
}
