//! [`PrepareContext`], what [`Node::prepare`](crate::Node::prepare) is given.

use crate::node::RenderConfig;
use crate::{ErrorReceiver, ErrorReporter, NodeKey};
use arc_lend::{Collector, Publisher, Reader};
use tutti_rt_notify::{Listener, Notifier, Notifiers, NotifiersHandle};

/// What [`Node::prepare`](crate::Node::prepare) is given: the settings to build for.
///
/// It also hands out [readers](Self::reader), a node's view of data that the program can replace
/// while the graph plays, and the [notifier](Self::notifier) of the node's background work.
///
/// A graph makes one for each `prepare` it calls. Code that calls `prepare` itself makes one with
/// [`new`](Self::new), over a [`Collector`] that frees old data.
///
/// ```
/// use arc_lend::Collector;
/// use tutti_graph_node::{PrepareContext, RenderConfig};
///
/// let config = RenderConfig::default();
/// let mut collector = Collector::new();
/// let cx = PrepareContext::new(&config, &mut collector);
/// assert_eq!(*cx.config(), config);
/// ```
#[derive(Debug)]
pub struct PrepareContext<'a> {
    config: &'a RenderConfig,
    collector: &'a mut Collector,
    key: Option<NodeKey>,
    notifiers: Option<&'a NotifiersHandle>,
    /// Made when first asked for.
    notifier: Option<(Notifier, Listener)>,
    error_notifier: Option<&'a Notifier>,
    /// Made when first asked for.
    error_reporter: Option<ErrorReporter>,
}

impl<'a> PrepareContext<'a> {
    /// Creates a context over a configuration and a collector.
    ///
    /// A graph does this for you. See [`PrepareContext`] for an example.
    pub fn new(config: &'a RenderConfig, collector: &'a mut Collector) -> Self {
        Self {
            config,
            collector,
            key: None,
            notifiers: None,
            notifier: None,
            error_notifier: None,
            error_reporter: None,
        }
    }

    /// Makes [`key`](Self::key) return `key`.
    ///
    /// A graph does this for you. See [`key`](Self::key) for an example.
    #[must_use]
    pub fn with_key(mut self, key: NodeKey) -> Self {
        self.key = Some(key);
        self
    }

    /// Returns the key that the node was added to its graph with, or `None` for a node that runs
    /// without a graph. A node prepared inside another one, with [`scope`](Self::scope), gets the
    /// key of the outer one.
    ///
    /// Use it where nodes of one kind should differ from each other, such as in when they do work
    /// that is spread over several blocks. What is derived from it is the same wherever the same
    /// keys are given, so a render repeats if whoever adds the nodes gives them the same keys. A
    /// counter of your own would depend on the order in which the nodes were made.
    ///
    /// # Examples
    ///
    /// ```
    /// use arc_lend::Collector;
    /// use tutti_graph_node::{NodeKey, PrepareContext, RenderConfig};
    ///
    /// let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// let cx = PrepareContext::new(&config, &mut collector).with_key(NodeKey::new(7));
    /// assert_eq!(cx.key(), Some(NodeKey::new(7)));
    /// ```
    #[must_use]
    pub fn key(&self) -> Option<NodeKey> {
        self.key
    }

    /// Makes [`notifier`](Self::notifier) create its notifiers in `notifiers`.
    ///
    /// A graph does this for you. See [`into_notifier`](Self::into_notifier) for an example.
    #[must_use]
    pub fn with_notifiers(mut self, notifiers: &'a NotifiersHandle) -> Self {
        self.notifiers = Some(notifiers);
        self
    }

    /// Returns the node's notifier. A notification makes the queue ask the node's
    /// [background work](crate::Node::take_work) again, and it notifies who waits for the graph's
    /// [readiness](crate::Readiness), of a node with work or without.
    ///
    /// Give it to whatever changes what the work must do, or what the readiness answers: the
    /// processor you are about to return, or a place where the node's handle finds it. It is the
    /// one the work gets as [`WorkContext::notifier`](crate::WorkContext::notifier). Notifying
    /// neither locks nor allocates, so the audio thread may do it.
    ///
    /// Each call returns the same notifier. It is made at the first call, so a node that does not
    /// ask costs nothing.
    ///
    /// Each `prepare` gets its own, and the one before is [closed](Notifier::is_closed) once that
    /// node is gone. So what outlives a `prepare`, such as a node's handle, keeps the notifier
    /// where every `prepare` can write it again, such as a `Mutex<Option<Notifier>>` shared with
    /// the node. A [`OnceLock`](std::sync::OnceLock) would keep the first one, which goes dead.
    ///
    /// A graph can also take back the node that was prepared last, when a transaction fails. So a
    /// handle that several nodes share keeps a list of notifiers, or refuses a second `prepare`
    /// while the first processor lives.
    ///
    /// Notifying does nothing if the node hands over neither work nor a readiness, once the queue
    /// is closed, and for a context that was not made [with notifiers](Self::with_notifiers).
    ///
    /// # Examples
    ///
    /// ```
    /// use arc_lend::Collector;
    /// use tutti_graph_node::{PrepareContext, RenderConfig};
    ///
    /// let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// let mut cx = PrepareContext::new(&config, &mut collector);
    /// let notifier = cx.notifier();
    /// // No queue is there to be told.
    /// assert!(notifier.is_closed());
    /// notifier.notify();
    /// ```
    pub fn notifier(&mut self) -> Notifier {
        if let Some((notifier, _)) = &self.notifier {
            return notifier.clone();
        }
        let (notifier, listener) = match self.notifiers {
            Some(notifiers) => notifiers.notifier(),
            None => new_closed_notifier(),
        };
        self.notifier = Some((notifier.clone(), listener));
        notifier
    }

    /// Has each [`report`](ErrorReporter::report) of the node's
    /// [error reporter](Self::error_reporter) notify `notifier`, which wakes who takes the errors.
    ///
    /// A graph does this for you.
    ///
    /// # Examples
    ///
    /// ```
    /// use arc_lend::Collector;
    /// use tutti_graph_node::tutti_rt_notify::Notifiers;
    /// use tutti_graph_node::{PrepareContext, RenderConfig};
    ///
    /// let (notifiers, _tick) = Notifiers::new();
    /// let (notifier, _listener) = notifiers.notifier();
    /// let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// let cx = PrepareContext::new(&config, &mut collector).with_error_notifier(&notifier);
    /// ```
    #[must_use]
    pub fn with_error_notifier(mut self, notifier: &'a Notifier) -> Self {
        self.error_notifier = Some(notifier);
        self
    }

    /// Returns what the node reports an error with outside its background work, such as a
    /// processor that reads a file in a graph that renders offline. See [`ErrorReporter`].
    ///
    /// Each call returns a clone of the same reporter. It is made at the first call, so a node that
    /// does not ask costs nothing. A graph takes what is reported once the node is added, or, for
    /// a node added in a transaction, once the transaction is kept: what a node reports that the
    /// graph refuses or an undone transaction added is dropped.
    ///
    /// # Examples
    ///
    /// ```
    /// use arc_lend::Collector;
    /// use tutti_graph_node::{PrepareContext, RenderConfig, WorkError};
    ///
    /// let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// let mut cx = PrepareContext::new(&config, &mut collector);
    /// let reporter = cx.error_reporter();
    /// reporter.report(WorkError::new("the file ends early"));
    /// ```
    pub fn error_reporter(&mut self) -> ErrorReporter {
        let notifier = self.error_notifier;
        self.error_reporter
            .get_or_insert_with(|| {
                let notifier = notifier.cloned().unwrap_or_else(|| new_closed_notifier().0);
                ErrorReporter::new(notifier)
            })
            .clone()
    }

    /// Returns what takes the errors that the node reports, if
    /// [`error_reporter`](Self::error_reporter) was called.
    ///
    /// This is for whoever serves the errors, such as a graph, or a test that looks at what a node
    /// reports. See [`ErrorReporter`] for an example.
    pub fn take_error_receiver(&mut self) -> Option<ErrorReceiver> {
        self.error_reporter
            .take()
            .map(|reporter| reporter.receiver())
    }

    /// Ends the context and returns the notifier and its listener, if
    /// [`notifier`](Self::notifier) was called.
    ///
    /// This is for whoever serves the work, such as a graph, or a test that looks at what a node
    /// notifies. A node is only lent the context, so it cannot take what it was to share.
    ///
    /// # Examples
    ///
    /// ```
    /// use arc_lend::Collector;
    /// use tutti_graph_node::tutti_rt_notify::Notifiers;
    /// use tutti_graph_node::{PrepareContext, RenderConfig};
    ///
    /// let (notifiers, _tick) = Notifiers::new();
    /// let handle = notifiers.handle();
    /// let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// let mut cx = PrepareContext::new(&config, &mut collector).with_notifiers(&handle);
    /// let notifier = cx.notifier();
    /// let (_, listener) = cx.into_notifier().expect("it was asked for");
    /// assert!(!notifier.is_closed());
    /// drop(listener);
    /// assert!(notifier.is_closed());
    /// ```
    #[must_use]
    pub fn into_notifier(self) -> Option<(Notifier, Listener)> {
        self.notifier
    }

    /// Calls `prepare` with a context like this one, but for `config`, as a node does that prepares
    /// another one inside it at another block size or sample rate. Both get the same
    /// [notifier](Self::notifier), since the outer node hands over the work of both, the same
    /// [error reporter](Self::error_reporter) and the same [key](Self::key).
    ///
    /// # Examples
    ///
    /// ```
    /// use arc_lend::Collector;
    /// use tutti_buffers::MaxBlock;
    /// use tutti_graph_node::{PrepareContext, RenderConfig, RenderMode};
    /// use tutti_units::{SampleRate, Samples};
    ///
    /// let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// let mut cx = PrepareContext::new(&config, &mut collector);
    /// let small = RenderConfig::new(
    ///     SampleRate::HZ_48000,
    ///     MaxBlock::new(Samples::new(64)).ok_or("no block")?,
    ///     RenderMode::Realtime,
    /// );
    /// let inner = cx.scope(&small, |cx| (*cx.config(), cx.notifier()));
    /// assert_eq!(inner.0, small);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn scope<R>(
        &mut self,
        config: &RenderConfig,
        prepare: impl FnOnce(&mut PrepareContext<'_>) -> R,
    ) -> R {
        let mut inner = PrepareContext {
            config,
            collector: &mut *self.collector,
            key: self.key,
            notifiers: self.notifiers,
            notifier: self.notifier.take(),
            error_notifier: self.error_notifier,
            error_reporter: self.error_reporter.take(),
        };
        let result = prepare(&mut inner);
        self.notifier = inner.notifier;
        self.error_reporter = inner.error_reporter;
        result
    }

    /// Returns the sample rate, the largest block and the render mode to build for.
    #[must_use]
    pub fn config(&self) -> &'a RenderConfig {
        self.config
    }

    /// Returns a processor's view of the data that `publisher` replaces.
    ///
    /// Data too large for an atomic, such as a table, reaches the audio thread this way. The
    /// program keeps the [`Publisher`] and the processor keeps the [`Reader`]. Build every reader
    /// here, not with [`Publisher::reader`].
    ///
    /// Doing so tells the collector about the data, so that old versions get freed. In a graph,
    /// that is `Graph::reclaim` of `tutti-graph`, and the program ticks no collector of its own.
    ///
    /// The collector keeps the data only once, however often it is named, and does not keep it
    /// alive. Once every publisher and reader of it is gone, it is forgotten. A graph drops
    /// processors on an ordinary thread, so the last reader never frees the data on the audio
    /// thread.
    ///
    /// It may allocate.
    ///
    /// # Examples
    ///
    /// Two readers of one table, which the collector lists once:
    ///
    /// ```
    /// use arc_lend::{Collector, Publisher};
    /// use tutti_graph_node::{PrepareContext, RenderConfig};
    ///
    /// let gains = Publisher::new(vec![1.0f32; 4]);
    /// let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// let mut cx = PrepareContext::new(&config, &mut collector);
    /// let mut first = cx.reader(&gains);
    /// let _second = cx.reader(&gains.clone());
    /// assert_eq!(first.lend().len(), 4);
    /// assert_eq!(collector.len(), 1);
    /// ```
    pub fn reader<T: Send + Sync + 'static>(&mut self, publisher: &Publisher<T>) -> Reader<T> {
        // R17 (docs/reference/src/requirements/nodes-wires.md): the graph frees the cells a node
        // reads. A cell stays named although `prepare` then fails; that keeps no cell alive.
        self.collector.add(publisher);
        publisher.reader()
    }
}

/// Returns a notifier that notifies nobody, of a set that is dropped at once.
fn new_closed_notifier() -> (Notifier, Listener) {
    #[cfg(not(loom))]
    let (notifiers, _) = Notifiers::new();
    // Under loom a model runs the tick itself, and a set is made another way.
    #[cfg(loom)]
    let (notifiers, _) = Notifiers::stepped();
    notifiers.notifier()
}
