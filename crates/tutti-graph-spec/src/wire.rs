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
/// Ports are ordered by key, then by index. A `Graph` checks that the index names a port of the
/// node's declaration when a wire that holds the port is connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Port<P> {
    /// The node that has the port.
    pub key: NodeKey,
    /// The position of the port in the node's declaration.
    pub index: P,
}

impl<P: PortIndex> fmt::Display for Port<P> {
    /// Prints the port as `audio output 0 of node 3`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} of node {}", self.index, self.key)
    }
}

impl<P> Port<P> {
    /// The port `index` of the node `key`.
    #[must_use]
    pub const fn new(key: NodeKey, index: P) -> Self {
        Self { key, index }
    }
}

/// A wire: the pair of ports it joins, an output port and an input port.
///
/// A wire is its two ports and nothing else: it has no gain, range, fade, delay or mode. Wires are
/// ordered by `from`, then `to`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Wire<O, I> {
    /// The output port the wire reads.
    pub from: Port<O>,
    /// The input port the wire feeds.
    pub to: Port<I>,
}

impl<O: PortIndex, I: PortIndex> fmt::Display for Wire<O, I> {
    /// Prints the wire as `audio output 0 of node 1 -> audio input 0 of node 2`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} -> {}", self.from, self.to)
    }
}

impl<O, I> Wire<O, I> {
    /// The wire from `from` to `to`.
    #[must_use]
    pub const fn new(from: Port<O>, to: Port<I>) -> Self {
        Self { from, to }
    }
}

/// A wire from an audio output port to an audio input port.
pub type AudioWire = Wire<AudioOutput, AudioInput>;

/// A wire from an event output port to an event input port.
pub type EventWire = Wire<EventOutput, EventInput>;

/// An audio wire or an event wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AnyWire {
    /// An audio wire.
    Audio(AudioWire),
    /// An event wire.
    Event(EventWire),
}

impl AnyWire {
    /// The keys of the node the wire leaves and the node it enters.
    pub(crate) const fn keys(self) -> (NodeKey, NodeKey) {
        match self {
            Self::Audio(w) => (w.from.key, w.to.key),
            Self::Event(w) => (w.from.key, w.to.key),
        }
    }
}

impl fmt::Display for AnyWire {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Audio(wire) => wire.fmt(f),
            Self::Event(wire) => wire.fmt(f),
        }
    }
}

impl From<AudioWire> for AnyWire {
    fn from(wire: AudioWire) -> Self {
        Self::Audio(wire)
    }
}

impl From<EventWire> for AnyWire {
    fn from(wire: EventWire) -> Self {
        Self::Event(wire)
    }
}
