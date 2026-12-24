//! [`Cells`], through which a node names the cells its processor reads.

use arc_lend::{Collector, Publisher};

/// The cells a node names in [`Node::collect`](crate::Node::collect): the `arc_lend` cells its
/// processor reads, whose old values the graph frees.
///
/// A value a publish retired while a loan borrowed it is freed by the next publish or reclaim of
/// its cell, so a cell nothing publishes to again would keep it. A named cell is reclaimed by
/// `Graph::reclaim` of `tutti-graph` (R17 of the
/// [reference](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/requirements/nodes-wires.md#r17)).
///
/// A named cell is added to a [`Collector`] with [`Collector::add`], which keeps no cell alive: it
/// is forgotten once every `Publisher` and `Reader` of it is dropped. That is enough, because the
/// graph drops a processor, and so its readers, on a control thread, so a reader that is the last
/// handle to a cell never frees it on the audio thread.
///
/// ```
/// use arc_lend::{Collector, Publisher};
/// use tutti_graph_node::Cells;
///
/// let gains = Publisher::new(vec![1.0f32; 4]);
/// let mut collector = Collector::new();
/// let mut cells = Cells::new(&mut collector);
/// cells.add(&gains);
/// cells.add(&gains.clone());
/// assert_eq!(collector.len(), 1);
/// ```
#[derive(Debug)]
pub struct Cells<'a> {
    collector: &'a mut Collector,
}

impl<'a> Cells<'a> {
    /// The cells named through this go to `collector`, whose owner ticks it.
    pub fn new(collector: &'a mut Collector) -> Self {
        Self { collector }
    }

    /// Names the cell of `publisher`. A cell named before, by this node or another, is kept once.
    pub fn add<T: Send + Sync + 'static>(&mut self, publisher: &Publisher<T>) {
        self.collector.add(publisher);
    }
}
