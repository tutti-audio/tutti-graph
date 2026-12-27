//! [`EditError`], why an edit of a [`Topology`](crate::Topology) was refused.

use crate::wire::{NodeKey, Wire};
use tutti_buffers::ChannelMap;
use tutti_graph_node::PortKind;

/// Why an edit of a [`Topology`](crate::Topology) was refused. A refused edit changes nothing.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EditError {
    /// The key is already a node or an output.
    #[error("the key {0} is already in the graph")]
    DuplicateNode(NodeKey),
    /// No node or output has the key.
    #[error("no node or output has the key {0}")]
    UnknownNode(NodeKey),
    /// The node has no port of that kind at that position.
    #[error("the node {node} has no {port_kind} port at position {position}: it has {port_count}")]
    UnknownPort {
        /// The node the wire names.
        node: NodeKey,
        /// The kind of port the wire names.
        port_kind: PortKind,
        /// The position the wire names.
        position: usize,
        /// How many ports of that kind the node has.
        port_count: usize,
    },
    /// The node has no main port of that kind, so it cannot be wired without naming a port.
    /// [`Declaration`](tutti_graph_node::Declaration#main-ports) says which port is the main
    /// one.
    #[error("the node {node} has no main {port_kind} port")]
    NoMainPort {
        /// The node asked for its main port.
        node: NodeKey,
        /// The signal and side asked for: [`PortKind::AudioInput`], [`PortKind::AudioOutput`],
        /// [`PortKind::EventInput`] or [`PortKind::EventOutput`].
        port_kind: PortKind,
    },
    /// An audio wire joins two ports with different channel maps.
    #[error("a wire cannot join the channel map {from:?} to the channel map {to:?}")]
    ChannelMismatch {
        /// The channel map of the source.
        from: Box<ChannelMap>,
        /// The channel map of the sink.
        to: Box<ChannelMap>,
    },
    /// The graph already has the wire.
    #[error("the wire {0} is already in the graph")]
    DuplicateWire(Wire),
    /// The wire would close a loop.
    #[error("the wire {0} would close a cycle")]
    Cycle(Wire),
}
