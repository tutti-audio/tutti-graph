//! [`EventRates`]: the rate of every event port of a graph, and [`RateFloors`]: the rates the graph's
//! sources carry from an earlier plan.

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
    push_limits: BTreeMap<Port<EventSource>, Rate>,
}

impl EventRates {
    /// Records the rate of what leaves `port`: the larger of `push_limit`, what its node may push,
    /// and the port's floor.
    pub(crate) fn insert_source(&mut self, port: Port<EventSource>, push_limit: Rate, floor: Rate) {
        self.sources.insert(port, push_limit.max(floor));
        self.push_limits.insert(port, push_limit);
    }

    /// The most events the node may push to `port` in any window: its declared rate over the rates
    /// that arrive at the node, without the port's own floor. `None` if the graph has no such port.
    #[must_use]
    pub fn push_limit<P: Into<EventSource>>(&self, port: Port<P>) -> Option<Rate> {
        self.push_limits.get(&port.end()).copied()
    }

    pub(crate) fn insert_sink(&mut self, port: Port<EventSink>, rate: Rate) {
        self.sinks.insert(port, rate);
    }

    /// The rate of what leaves `port`, an output or in-place port or the `EventSource` that holds
    /// one: the larger of its [`push_limit`](Self::push_limit) and its floor, which every value, line
    /// and tap of it is sized from. `None` if the graph has no such port.
    #[must_use]
    pub fn source<P: Into<EventSource>>(&self, port: Port<P>) -> Option<Rate> {
        self.sources.get(&port.end()).copied()
    }

    /// The rate of what arrives at `port`, an input or in-place port or the `EventSink` that holds
    /// one: the sum of the rates of its wires, or `None` if the graph has no such port.
    #[must_use]
    pub fn sink<P: Into<EventSink>>(&self, port: Port<P>) -> Option<Rate> {
        self.sinks.get(&port.end()).copied()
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

/// A rate for some of a graph's event sources that the plan's sizes do not go below: the rate a
/// source's events may still have in its window or its line, carried from an earlier plan.
///
/// A source's events are sized from the larger of its rate and its floor, and so is everything its
/// events reach; what its node may push is still its own rate. A source with no floor has a floor of
/// zero.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RateFloors(BTreeMap<Port<EventSource>, Rate>);

impl RateFloors {
    /// No floor at all.
    #[must_use]
    pub const fn new() -> Self {
        Self(BTreeMap::new())
    }

    /// Sets the floor of `port` to `rate`; a floor of zero removes it.
    pub fn set<P: Into<EventSource>>(&mut self, port: Port<P>, rate: Rate) {
        if rate == Rate::ZERO {
            self.0.remove(&port.end());
        } else {
            self.0.insert(port.end(), rate);
        }
    }

    /// The floor of `port`: zero when it has none.
    #[must_use]
    pub fn get<P: Into<EventSource>>(&self, port: Port<P>) -> Rate {
        self.0.get(&port.end()).copied().unwrap_or(Rate::ZERO)
    }

    /// Every floor above zero, in port order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (Port<EventSource>, Rate)> + '_ {
        self.0.iter().map(|(&port, &rate)| (port, rate))
    }

    /// Whether no source has a floor.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
