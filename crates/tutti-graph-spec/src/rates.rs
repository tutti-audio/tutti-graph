//! [`EventRates`]: the rate of every event port of a graph.

use crate::wire::{NodeKey, Port};
use std::collections::BTreeMap;
use tutti_graph_node::{EventSink, EventSource, Rate};

/// The rate of every event port of a graph: what arrives at each sink and what leaves each source.
///
/// Made by [`Topology::event_rates`](crate::Topology::event_rates). A rate is the most events in any window
/// of the largest block; every event value, line and buffer of a plan is sized from it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EventRates {
    sources: BTreeMap<Port<EventSource>, Rate>,
    sinks: BTreeMap<Port<EventSink>, Rate>,
}

impl EventRates {
    pub(crate) fn insert_source(&mut self, port: Port<EventSource>, rate: Rate) {
        self.sources.insert(port, rate);
    }

    pub(crate) fn insert_sink(&mut self, port: Port<EventSink>, rate: Rate) {
        self.sinks.insert(port, rate);
    }

    /// The rate of what leaves `port`, an output or in-place port or the `EventSource` that holds
    /// one: what its node states over the rates of the node's sinks. The node may push that many
    /// events in any window, and every value of it is sized from it. `None` if the graph has no such
    /// port.
    #[must_use]
    pub fn source<P: Into<EventSource>>(&self, port: Port<P>) -> Option<Rate> {
        self.sources.get(&port.to_end()).copied()
    }

    /// The rate of what arrives at `port`, an input or in-place port or the `EventSink` that holds
    /// one: the sum of the rates of its wires and of the draining wires into it, or `None` if the
    /// graph has no such port.
    #[must_use]
    pub fn sink<P: Into<EventSink>>(&self, port: Port<P>) -> Option<Rate> {
        self.sinks.get(&port.to_end()).copied()
    }

    /// Every source and its rate, in port order.
    pub fn sources(&self) -> impl ExactSizeIterator<Item = (Port<EventSource>, Rate)> + '_ {
        self.sources.iter().map(|(&port, &rate)| (port, rate))
    }

    /// The smallest key of a node with a saturated rate, at a source or at a sink: a rate too large
    /// for any buffer. `None` when no rate saturated.
    #[must_use]
    pub fn first_saturated(&self) -> Option<NodeKey> {
        let sources = self
            .sources
            .iter()
            .filter(|(_, rate)| rate.is_saturated())
            .map(|(port, _)| port.node);
        let sinks = self
            .sinks
            .iter()
            .filter(|(_, rate)| rate.is_saturated())
            .map(|(port, _)| port.node);
        sources.chain(sinks).min()
    }
}
