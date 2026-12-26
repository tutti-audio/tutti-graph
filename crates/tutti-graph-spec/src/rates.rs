//! [`EventRates`]: the rate of every event port of a graph.

use crate::wire::{NodeKey, Port};
use std::collections::BTreeMap;
use tutti_graph_node::{EventSink, EventSource, Rate};

/// The rate of every event port of a graph: what arrives at each sink and what leaves each source.
///
/// A *rate* is the most events in any span of one largest block. Every event buffer and delay line
/// of a plan is sized from it. [`Topology::event_rates`](crate::Topology::event_rates) makes one;
/// see it for an example.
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

    /// Returns the rate of what leaves `port`, or `None` if the graph has no such port.
    ///
    /// It is what the node states, worked out from the rates at its sinks, plus the releases of its
    /// final call. Every value of the port is sized from it.
    ///
    /// See [`Topology::event_rates`](crate::Topology::event_rates) for an example.
    #[must_use]
    pub fn source<P: Into<EventSource>>(&self, port: Port<P>) -> Option<Rate> {
        self.sources.get(&port.to_end()).copied()
    }

    /// Returns the rate of what arrives at `port`, or `None` if the graph has no such port.
    ///
    /// It is the sum of the rates of the wires into it, draining wires included.
    ///
    /// See [`Topology::event_rates`](crate::Topology::event_rates) for an example.
    #[must_use]
    pub fn sink<P: Into<EventSink>>(&self, port: Port<P>) -> Option<Rate> {
        self.sinks.get(&port.to_end()).copied()
    }

    /// Returns every source and its rate, in port order.
    pub fn sources(&self) -> impl ExactSizeIterator<Item = (Port<EventSource>, Rate)> + '_ {
        self.sources.iter().map(|(&port, &rate)| (port, rate))
    }

    /// Returns the smallest key of a node with a rate too large for any buffer, or `None`.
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
