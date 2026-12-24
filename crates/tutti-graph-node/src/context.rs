//! [`PrepareContext`], what [`Node::prepare`](crate::Node::prepare) is given.

use crate::node::RenderConfig;
use arc_lend::{Collector, Publisher, Reader};

/// What [`Node::prepare`](crate::Node::prepare) is given: the [`RenderConfig`] to build for, and the
/// [`Collector`] to which [`reader`](Self::reader) names each cell the node reads.
///
/// The graph makes one for each `prepare` it runs, over its own collector. A caller that prepares a
/// node itself makes one over a collector it ticks, or drops if it reclaims no cell.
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
    /// A context that gives `config`, and names to `collector` the cell of each reader it builds.
    pub fn new(config: &'a RenderConfig, collector: &'a mut Collector) -> Self {
        Self { config, collector }
    }

    /// The configuration the node is built for: the sample rate, the largest block and the render
    /// mode.
    #[must_use]
    pub fn config(&self) -> &'a RenderConfig {
        self.config
    }

    /// A reader of the cell of `publisher`, for the node's processor. It names the cell to the
    /// collector, whose owner's ticks then free the cell's old values: `Graph::reclaim` of
    /// `tutti-graph` for a node the graph prepares (R17 of the
    /// [reference](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/requirements/nodes-wires.md#r17)).
    /// A node builds every reader here; one built with [`Publisher::reader`] names no cell.
    ///
    /// The cell is named with [`Collector::add`], which keeps it once however often it is named and
    /// keeps no cell alive: it is forgotten once every `Publisher` and `Reader` of it is dropped.
    /// That is enough, because the graph drops a processor, and so its readers, on a control
    /// thread, so a reader that is the last handle to a cell never frees it on the audio thread.
    ///
    /// It may allocate, as [`Publisher::reader`] does.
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
        self.collector.add(publisher);
        publisher.reader()
    }
}
