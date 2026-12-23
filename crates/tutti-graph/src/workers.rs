//! [`Workers`]: the threads the graph started for its pool.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;

/// The workers the graph started, and how many of them the system refused real-time priority.
///
/// Dropping it joins each worker that has returned; a worker still running returns once the
/// renderer is dropped, and is left to.
pub(crate) struct Workers {
    threads: Vec<JoinHandle<()>>,
    refused: Arc<AtomicUsize>,
}

impl Workers {
    pub(crate) fn new(threads: Vec<JoinHandle<()>>, refused: Arc<AtomicUsize>) -> Self {
        Self { threads, refused }
    }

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
