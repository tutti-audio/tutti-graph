//! [`ErrorReporter`], with which a node reports an error outside its background work.

use crate::WorkError;
use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tutti_rt_notify::Notifier;

/// How many errors are kept until whoever serves them takes them.
const MAX_WAITING_ERRORS: usize = 8;

/// Reports an error of a node, outside its [background work](crate::Node::take_work): such as of a
/// clip that reads in its processor, in a graph that renders offline.
///
/// Get one with [`PrepareContext::error_reporter`](crate::PrepareContext::error_reporter). In a
/// graph, the errors reach the callback of `WorkQueue::run` and `WorkQueue::run_for` of
/// `tutti-graph`, as the errors of a work do, with the key of the node. Nothing is reported of a
/// node that is removed from its graph: see `WorkQueue::run`.
///
/// Only 8 errors wait to be taken: while they do, later ones are dropped, as the first is usually
/// the cause of the others.
///
/// A clone reports for the same node.
///
/// # Examples
///
/// ```
/// use std::io;
/// use arc_lend::Collector;
/// use tutti_graph_node::{PrepareContext, RenderConfig, WorkError};
///
/// let (config, mut collector) = (RenderConfig::default(), Collector::new());
/// let mut cx = PrepareContext::new(&config, &mut collector);
/// let reporter = cx.error_reporter();
/// reporter.report(WorkError::new(io::Error::other("the disk is gone")));
///
/// let receiver = cx.take_error_receiver().ok_or("a reporter was asked for")?;
/// assert_eq!(receiver.take_errors().count(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone)]
pub struct ErrorReporter {
    errors: Arc<WaitingErrors>,
}

struct WaitingErrors {
    queue: Mutex<VecDeque<WorkError>>,
    notifier: Notifier,
}

impl WaitingErrors {
    fn queue(&self) -> MutexGuard<'_, VecDeque<WorkError>> {
        // Nothing of the app runs while it is locked.
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ErrorReporter {
    pub(crate) fn new(notifier: Notifier) -> Self {
        Self {
            errors: Arc::new(WaitingErrors {
                queue: Mutex::default(),
                notifier,
            }),
        }
    }

    /// Returns what takes the errors.
    pub(crate) fn receiver(&self) -> ErrorReceiver {
        ErrorReceiver {
            errors: Arc::clone(&self.errors),
        }
    }

    /// Reports `error`. It is dropped if 8 errors wait already.
    ///
    /// It locks and may allocate or drop `error`, so do not call it on the audio thread of a graph
    /// that plays live: report from the [background work](crate::BackgroundWork) there.
    pub fn report(&self, error: WorkError) {
        let refused = {
            let mut queue = self.errors.queue();
            if queue.len() < MAX_WAITING_ERRORS {
                queue.push_back(error);
                None
            } else {
                Some(error)
            }
        };
        // Outside the lock: its drop is code of the app, which may report.
        drop(refused);
        self.errors.notifier.notify();
    }
}

impl fmt::Debug for ErrorReporter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ErrorReporter").finish_non_exhaustive()
    }
}

/// Takes what the [`ErrorReporter`]s of one node report, for whoever serves them, such as a graph.
///
/// Get it with [`PrepareContext::take_error_receiver`](crate::PrepareContext::take_error_receiver).
/// See [`ErrorReporter`] for an example.
pub struct ErrorReceiver {
    errors: Arc<WaitingErrors>,
}

impl ErrorReceiver {
    /// Takes the errors that wait, the oldest first.
    pub fn take_errors(&self) -> impl Iterator<Item = WorkError> + use<> {
        std::mem::take(&mut *self.errors.queue()).into_iter()
    }

    /// Returns whether no error waits.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.errors.queue().is_empty()
    }

    /// Returns whether every [`ErrorReporter`] is dropped, so that no more errors come. It stays
    /// `true`.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        Arc::strong_count(&self.errors) == 1
    }
}

impl fmt::Debug for ErrorReceiver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ErrorReceiver").finish_non_exhaustive()
    }
}
