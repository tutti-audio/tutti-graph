//! [`Workers`]: the threads the graph started for its pool, and the [`PoolSettings`] that start
//! them.

use crate::priority::request_realtime;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use tutti_graph_pool::{ThreadBuilder, ThreadPool, ThreadPoolBuildError, ThreadPoolBuilder};

type SpawnHandler = Box<dyn FnMut(ThreadBuilder) -> io::Result<()> + Send>;

/// The pool a builder is asked to start.
#[derive(Default)]
pub(crate) struct PoolSettings {
    /// The workers besides the rendering thread; `None` for the available parallelism less one.
    pub(crate) workers: Option<usize>,
    /// Starts each worker in place of the graph.
    pub(crate) spawn: Option<SpawnHandler>,
}

impl PoolSettings {
    /// Builds the pool, and returns it with the threads the graph started for it: none when
    /// `spawn` started them.
    pub(crate) fn start(self) -> Result<(ThreadPool, Workers), ThreadPoolBuildError> {
        let count = self.workers.unwrap_or_else(|| {
            std::thread::available_parallelism().map_or(0, |count| count.get() - 1)
        });
        let refused = Arc::new(AtomicUsize::new(0));
        let (started, threads) = mpsc::channel();
        let spawn = self.spawn.unwrap_or_else(|| {
            let refused = Arc::clone(&refused);
            Box::new(move |worker: ThreadBuilder| start_worker(worker, &refused, &started))
        });
        let pool = ThreadPoolBuilder::new()
            .workers(count)
            .spawn_handler(spawn)
            .build()?;
        let threads = threads.try_iter().collect();
        Ok((pool, Workers { threads, refused }))
    }
}

/// The workers the graph started, and how many of them the system refused real-time priority.
///
/// Dropping it joins each worker that has returned; a worker still running returns once the
/// renderer is dropped, and is left to.
pub(crate) struct Workers {
    threads: Vec<JoinHandle<()>>,
    refused: Arc<AtomicUsize>,
}

impl Workers {
    pub(crate) fn without_priority(&self) -> usize {
        self.refused.load(Ordering::Relaxed)
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        for thread in self.threads.drain(..) {
            if thread.is_finished() {
                let _ = thread.join();
            }
        }
    }
}

/// Starts `worker` on a named thread that asks for real-time priority, counting a refusal in
/// `refused`, and sends the thread's handle on `started`.
fn start_worker(
    worker: ThreadBuilder,
    refused: &Arc<AtomicUsize>,
    started: &mpsc::Sender<JoinHandle<()>>,
) -> io::Result<()> {
    let refused = Arc::clone(refused);
    let thread = std::thread::Builder::new()
        .name(worker.name())
        .spawn(move || {
            if !request_realtime() {
                refused.fetch_add(1, Ordering::Relaxed);
            }
            worker.run();
        })?;
    // The receiver lives until `start` returns, after the pool has started every worker.
    let _ = started.send(thread);
    Ok(())
}
