//! [`BackgroundWork`]: what a node needs done away from the audio thread, and [`Readiness`].

use std::error::Error;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Duration;

use tutti_rt_notify::Notifier;
use tutti_units::{Frame, Seconds};

/// Work that must be done now and then for a node, such as reading its file.
///
/// A node hands it over with [`Node::take_work`](crate::Node::take_work), and `tutti-graph`'s
/// `WorkQueue` serves it on threads of the app. No method runs on the audio thread, so each may
/// block and allocate. A queue never calls two methods of one work at the same time.
///
/// [`due`](Self::due) says how urgent the next step is, and [`step`](Self::step) does it. The queue
/// asks `due` after each step, and when the work's [notifier](WorkContext::notifier) was used.
/// After a step that failed, it waits 10 ms before it asks. No lock of the queue is held in either
/// method, so both may call it.
///
/// # Examples
///
/// Work that counts the blocks a node saw. The node notifies once a block:
///
/// ```
/// use std::sync::Arc;
/// use std::sync::atomic::{AtomicUsize, Ordering};
/// use std::time::Duration;
/// use tutti_graph_node::{BackgroundWork, Due, WorkContext, WorkError};
/// use tutti_units::Seconds;
///
/// struct CountBlocks {
///     pending: Arc<AtomicUsize>,
///     total: usize,
/// }
///
/// impl BackgroundWork for CountBlocks {
///     fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
///         if self.pending.load(Ordering::Acquire) > 0 {
///             Due::Now { time_left: Seconds::ZERO }
///         } else {
///             Due::After { wait: Duration::from_secs(1), time_left: None }
///         }
///     }
///
///     fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
///         self.total += self.pending.swap(0, Ordering::AcqRel);
///         Ok(())
///     }
/// }
/// ```
pub trait BackgroundWork: Send {
    /// Returns how urgent the next step is. It should be quick and read nothing.
    fn due(&mut self, cx: &mut WorkContext<'_>) -> Due;

    /// Does one step of bounded length, such as reading one page of a file.
    ///
    /// # Errors
    ///
    /// Returns what failed, once. The work is still asked and stepped afterwards, as
    /// [`incoming`](std::net::TcpListener::incoming) goes on after an error.
    fn step(&mut self, cx: &mut WorkContext<'_>) -> Result<(), WorkError>;
}

/// When a [`BackgroundWork`] should take its next step. See [`BackgroundWork`] for an example.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Due {
    /// At once. Of the works that say so, the one that runs out first goes first. A work whose
    /// [`After`](Self::After) wait has passed is not kept waiting by these for long: it goes as if
    /// it ran out 100 ms after its wait ended, at the latest.
    Now {
        /// How long until something is missing, such as sound that is not yet read.
        time_left: Seconds,
    },
    /// When the notifier is used, or after `wait` at the latest.
    ///
    /// An answer can bring that time forward, but not push it back: the earliest one since the
    /// last step holds, so that a work that is asked often still gets its step. A work whose time
    /// has moved on keeps it itself: the step that comes too early does nothing, and the answers
    /// after it count anew.
    After {
        /// The longest wait, counted from the first answer since the last step.
        wait: Duration,
        /// How long until something is missing, or `None` if nothing will be.
        time_left: Option<Seconds>,
    },
    /// There is nothing left to do, ever. The queue drops the work.
    Done,
}

/// What a queue passes to a [`BackgroundWork`] with each call, as `Future::poll` gets a context.
///
/// # Examples
///
/// A test of a node can call its work by hand:
///
/// ```
/// use tutti_graph_node::WorkContext;
/// use tutti_graph_node::tutti_rt_notify::Notifiers;
/// use tutti_units::Frame;
///
/// let (notifiers, _tick) = Notifiers::new();
/// let (notifier, _listener) = notifiers.notifier();
/// let cx = WorkContext::new(Frame::ZERO, &notifier);
/// assert_eq!(cx.first_unrendered_frame(), Frame::ZERO);
/// cx.notifier().notify();
/// ```
#[derive(Debug)]
pub struct WorkContext<'a> {
    first_unrendered_frame: Frame,
    notifier: &'a Notifier,
}

impl<'a> WorkContext<'a> {
    /// Creates a context for a graph that has rendered up to `first_unrendered_frame`, with the
    /// `notifier` of one work.
    #[must_use]
    pub const fn new(first_unrendered_frame: Frame, notifier: &'a Notifier) -> Self {
        Self {
            first_unrendered_frame,
            notifier,
        }
    }

    /// Returns the first frame the graph has not rendered yet.
    #[must_use]
    pub const fn first_unrendered_frame(&self) -> Frame {
        self.first_unrendered_frame
    }

    /// Returns the notifier of this work. A notification makes the queue ask this work again.
    ///
    /// Clone it and give it to whatever changes what the work must do: the node's processor, its
    /// handle, or something many nodes follow. A node has it before the work is first asked, from
    /// [`PrepareContext::notifier`](crate::PrepareContext::notifier).
    ///
    /// Notifying neither locks nor allocates, so the audio thread may do it. The work is asked
    /// soon after, on a thread that serves the queue.
    ///
    /// Each work has its own. Something shared by many nodes keeps every notifier it was given,
    /// and drops those that are [closed](Notifier::is_closed).
    #[must_use]
    pub const fn notifier(&self) -> &'a Notifier {
        self.notifier
    }
}

/// Why a step of [`BackgroundWork`] failed.
///
/// A clone is the same error. Its drop catches a panic of the drop of the error inside.
///
/// # Examples
///
/// ```
/// use std::io;
/// use tutti_graph_node::WorkError;
///
/// let error = WorkError::new(io::Error::other("the disk is gone")).with_name("kick.wav");
/// assert_eq!(error.name(), Some("kick.wav"));
/// assert_eq!(error.to_string(), "kick.wav: the disk is gone");
/// assert!(error.get_ref().is::<io::Error>());
/// ```
#[derive(Clone)]
pub struct WorkError {
    name: Option<Arc<str>>,
    /// `None` only in the drop.
    source: Option<Arc<dyn Error + Send + Sync>>,
}

impl WorkError {
    /// Creates the error of a failed step. See [`WorkError`] for an example.
    #[must_use]
    pub fn new(error: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self {
            name: None,
            source: Some(Arc::from(error.into())),
        }
    }

    /// Creates the error from one that is shared, such as with a handle that shows it too.
    /// [`get_ref`](Self::get_ref) then returns the shared error itself, where
    /// [`new`](Self::new) would return the `Arc` around it.
    ///
    /// ```
    /// use std::io;
    /// use std::sync::Arc;
    /// use tutti_graph_node::WorkError;
    ///
    /// let fault = Arc::new(io::Error::other("the disk is gone"));
    /// let error = WorkError::from_shared(fault);
    /// assert!(error.get_ref().is::<io::Error>());
    /// ```
    #[must_use]
    pub fn from_shared(error: Arc<dyn Error + Send + Sync>) -> Self {
        Self {
            name: None,
            source: Some(error),
        }
    }

    /// Says which file or sound failed.
    #[must_use]
    pub fn with_name(mut self, name: impl Into<Arc<str>>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Returns the name of the file or sound that failed, if it has one.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Returns the error that was passed to [`new`](Self::new).
    #[must_use]
    pub fn get_ref(&self) -> &(dyn Error + Send + Sync + 'static) {
        match &self.source {
            Some(source) => &**source,
            None => &fmt::Error,
        }
    }
}

impl fmt::Debug for WorkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkError")
            .field("name", &self.name)
            .field("source", &self.get_ref())
            .finish()
    }
}

impl Drop for WorkError {
    /// The last clone drops the error that was passed in, which is code of the app. Its panic is
    /// caught, so that whoever drops a `WorkError` need not.
    fn drop(&mut self) {
        let source = self.source.take();
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| drop(source))) {
            // The payload of that panic could panic again in its own drop.
            if let Err(payload) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                std::mem::forget(payload);
            }
        }
    }
}

impl fmt::Display for WorkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.name {
            Some(name) => write!(f, "{name}: {}", self.get_ref()),
            None => fmt::Display::fmt(self.get_ref(), f),
        }
    }
}

impl Error for WorkError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.get_ref())
    }
}

/// Whether a node can start, such as a clip that has read what comes where its song is.
///
/// A node returns one from [`Node::readiness`](crate::Node::readiness), and `tutti-graph` asks all
/// of them in `Graph::is_ready`. It is read on ordinary threads. A node whose work is gone, because
/// it said [`Due::Done`], panicked or the queue was closed, counts as ready without being asked.
///
/// Whatever makes a node ready, its processor, its handle or its work, notifies the node's
/// [notifier](crate::PrepareContext::notifier), and a thread that serves the graph's queue then
/// notifies who waits for readiness. With [background work](crate::Node::take_work) the
/// notification asks the work first and each asking notifies the waiters, so what a step of the
/// work does needs no notification of its own.
///
/// # Examples
///
/// ```
/// use std::sync::Arc;
/// use std::sync::atomic::{AtomicBool, Ordering};
/// use tutti_graph_node::Readiness;
///
/// /// Whether the node's work has read the start of its file.
/// struct FileStartRead(Arc<AtomicBool>);
///
/// impl Readiness for FileStartRead {
///     fn is_ready(&self) -> bool {
///         self.0.load(Ordering::Acquire)
///     }
/// }
/// ```
pub trait Readiness: Send + Sync {
    /// Returns whether the node has nothing more to wait for.
    ///
    /// `true` means that waiting longer changes nothing. It is an answer about blocks that are
    /// rendered; a node cannot know that none will be.
    ///
    /// So a node that needs a block before it can tell, such as one that has not yet read where
    /// the song went, returns `false` for as long as nothing renders. Whoever waits for it has to
    /// learn from elsewhere that rendering has stopped, such as from a lost sound device.
    ///
    /// A node that follows a transport answers for where that transport is going, with the commands
    /// that still wait to take effect, so that `false` comes as soon as it has been sent elsewhere.
    /// A snapshot of the transport shows a move only from the frame it takes effect on, so look at
    /// the changes queued after it too. A node that has failed returns `true`: waiting would not
    /// help it.
    fn is_ready(&self) -> bool;
}
