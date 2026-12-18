//! Why an edit of a [`Graph`](crate::Graph) was refused.

use super::MAX_LATENCY;
use crate::wire::{NodeKey, Port, Wire};
use tutti_buffers::ChannelMap;
use tutti_graph_node::{Arrival, EventCapacity, EventInput, PortKind};
use tutti_units::Latency;

/// Why an edit of a [`Graph`](crate::Graph) was refused. A refused edit leaves the `Graph` unchanged.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EditError {
    /// The key is already a node or an output of the `Graph`.
    #[error("the key {0} is already in the graph")]
    DuplicateNode(NodeKey),
    /// The call names a node or output that is not in the `Graph`.
    #[error("no node or output has the key {0}")]
    UnknownNode(NodeKey),
    /// The call names a port past the node's ports of that kind.
    #[error("the node {node} has no {port_kind} port at position {position}: it has {port_count}")]
    UnknownPort {
        /// The node the call named.
        node: NodeKey,
        /// The kind of the port.
        port_kind: PortKind,
        /// The position the call named.
        position: usize,
        /// How many ports of that kind the node has.
        port_count: usize,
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
    DuplicateWire(Wire),
    /// The wire would close a cycle.
    #[error("the wire {0} would close a cycle")]
    Cycle(Wire),
    /// The wire would make the sum at its event input port hold more events than an
    /// [`EventCapacity`] can.
    #[error(
        "the wire {wire} would make the sum at {port} hold {total_events} events, at most {} fit",
        EventCapacity::MAX.get()
    )]
    EventSumCapacity {
        /// The wire that was refused.
        wire: Wire,
        /// The event input port the wires sum at.
        port: Port<EventInput>,
        /// The events the sum would hold: the sum of the capacities of its sources.
        total_events: usize,
    },
    /// The latency a node states is past [`MAX_LATENCY`].
    #[error(
        "the node {node} states a latency of {} frames, past the budget of {} frames",
        .latency.samples().get(), MAX_LATENCY.samples().get()
    )]
    NodeLatency {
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
        wire: Wire,
        /// The largest arrival the wire would cause downstream of it.
        arrival: Arrival,
    },
}
