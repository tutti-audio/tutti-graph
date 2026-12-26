//! [`PrepareContext`], what [`Node::prepare`](crate::Node::prepare) is given.

use crate::node::RenderConfig;
use arc_lend::{Collector, Publisher, Reader};

/// What [`Node::prepare`](crate::Node::prepare) is given: the settings to build for.
///
/// It also hands out [readers](Self::reader), a node's view of data that the program can replace
/// while the graph plays.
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
}

impl<'a> PrepareContext<'a> {
    /// Creates a context over a configuration and a collector.
    ///
    /// A graph does this for you. See [`PrepareContext`] for an example.
    pub fn new(config: &'a RenderConfig, collector: &'a mut Collector) -> Self {
        Self { config, collector }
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
