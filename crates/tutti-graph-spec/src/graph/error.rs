//! Why an edit of a [`Graph`](crate::Graph) was refused.

use super::MAX_LATENCY;
use crate::wire::{AnyWire, NodeKey};
use tutti_buffers::ChannelMap;
use tutti_graph_node::{Arrival, EventCapacity, PortKind};
use tutti_units::Latency;

/// A port named by a call: the node, the kind of port and its position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortRef {
    /// The node the port belongs to.
    pub key: NodeKey,
    /// The kind of the port.
    pub kind: PortKind,
    /// The position the call named.
    pub position: usize,
}

/// Why an edit of a [`Graph`](crate::Graph) was refused. A refused edit leaves the `Graph` unchanged.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EditError {
    /// The key is already a node or an output of the `Graph`.
    #[error("the key {0} is already in the graph")]
    DuplicateKey(NodeKey),
    /// The call names a node or output that is not in the `Graph`.
    #[error("no node or output has the key {0}")]
    NoSuchNode(NodeKey),
    /// The call names a port past the node's ports of that kind.
    #[error(
        "the node {} has no {} port at position {}: it has {count}",
        .port.key, .port.kind, .port.position
    )]
    NoSuchPort {
        /// The port the call named.
        port: PortRef,
        /// How many ports of that kind the node has.
        count: usize,
    },
    /// The two ports of a wire have different channel maps. A channel map is large, so the
    /// variant boxes both.
    #[error("a wire cannot join the channel map {from:?} to the channel map {to:?}")]
    ChannelMismatch {
        /// The map of the output port.
        from: Box<ChannelMap>,
        /// The map of the input port.
        to: Box<ChannelMap>,
    },
    /// The wire is already in the `Graph`.
    #[error("the wire {0} is already in the graph")]
    DuplicateWire(AnyWire),
    /// The wire would close a cycle.
    #[error("the wire {0} would close a cycle")]
    Cycle(AnyWire),
    /// The wire would make the join at its event input port hold more events than a
    /// [`EventCapacity`] can.
    #[error(
        "the wire {wire} would make the join at {} port {} of node {} hold {events} events, \
         at most {} fit",
        .port.kind, .port.position, .port.key, EventCapacity::MAX.get()
    )]
    JoinCapacity {
        /// The wire that was refused.
        wire: AnyWire,
        /// The event input port the wires join at.
        port: PortRef,
        /// The events the join would hold: the sum of the capacities of its sources.
        events: usize,
    },
    /// The latency a node states is past [`MAX_LATENCY`].
    #[error(
        "the node {node} states a latency of {} frames, past the budget of {} frames",
        .latency.samples().get(), MAX_LATENCY.samples().get()
    )]
    Latency {
        /// The node whose declaration was refused.
        node: NodeKey,
        /// The latency it states.
        latency: Latency,
    },
    /// The wire would make the arrival of a node or output past [`MAX_LATENCY`].
    #[error(
        "the wire {wire} would make a node or output arrive after {} frames, past the budget of \
         {} frames",
        .arrival.get().get(), MAX_LATENCY.samples().get()
    )]
    PathLatency {
        /// The wire that was refused.
        wire: AnyWire,
        /// The largest arrival the wire would cause downstream of it.
        arrival: Arrival,
    },
}
