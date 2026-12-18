//! The names a `Graph` is built from: node keys, ports and wires.

use core::fmt;
use tutti_graph_node::{AudioInput, AudioOutput, EventInput, EventOutput, PortIndex};

/// The key of a node or an output: a `u64` the caller supplies, unique in a [`Graph`](crate::Graph).
///
/// The numeric order of the keys is the canonical order of the graph: it orders the sum of several
/// wires into one port, the merge of events and the index of a node.
///
/// ```
/// use tutti_graph_spec::NodeKey;
///
/// assert!(NodeKey::new(9) < NodeKey::new(10));
/// assert_eq!(NodeKey::new(7).get(), 7);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeKey(u64);

impl NodeKey {
    /// The key `raw`.
    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// The number of the key.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for NodeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A port of a node: the node's key and a port index into that node's declaration.
///
/// Ports are ordered by node, then by index. A `Graph` checks that the index names a port of the
/// node's declaration when a wire that holds the port is connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Port<P> {
    /// The node that has the port.
    pub node: NodeKey,
    /// The position of the port in the node's declaration.
    pub index: P,
}

impl<P: PortIndex> fmt::Display for Port<P> {
    /// Prints the port as `audio output 0 of node 3`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} of node {}", self.index, self.node)
    }
}

impl<P> Port<P> {
    /// The port `index` of the node `node`.
    #[must_use]
    pub const fn new(node: NodeKey, index: P) -> Self {
        Self { node, index }
    }
}

/// A wire joins an output port to an input port of one signal.
///
/// A wire is its two ports and nothing else: it has no gain, range, fade, delay or mode. The
/// variants are the only constructors and name the port types, so an audio output cannot be wired
/// to an event input. Wires are ordered by signal, then by `from`, then by `to`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Wire {
    /// A wire from an audio output port to an audio input port.
    Audio {
        /// The output port the wire reads.
        from: Port<AudioOutput>,
        /// The input port the wire feeds.
        to: Port<AudioInput>,
    },
    /// A wire from an event output port to an event input port.
    Event {
        /// The output port the wire reads.
        from: Port<EventOutput>,
        /// The input port the wire feeds.
        to: Port<EventInput>,
    },
}

impl Wire {
    /// The keys of the two nodes the wire joins: the node it leaves and the node it enters.
    #[must_use]
    pub const fn endpoints(self) -> (NodeKey, NodeKey) {
        match self {
            Self::Audio { from, to } => (from.node, to.node),
            Self::Event { from, to } => (from.node, to.node),
        }
    }
}

impl fmt::Display for Wire {
    /// Prints the wire as `audio output 0 of node 1 -> audio input 0 of node 2`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Audio { from, to } => write!(f, "{from} -> {to}"),
            Self::Event { from, to } => write!(f, "{from} -> {to}"),
        }
    }
}
