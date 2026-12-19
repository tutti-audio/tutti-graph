//! The names a `Topology` is built from: node keys, ports and wires.

use core::fmt;
use tutti_graph_node::{AudioSink, AudioSource, EventSink, EventSource};

/// The key of a node or an output: a `u64` the caller supplies, unique in a [`Topology`](crate::Topology).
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

/// A port of a node: the node's key and a port of that node's declaration.
///
/// `P` is a port index (`AudioInput`, ...) or a wire end that holds one (`AudioSource`, ...).
/// Ports are ordered by node, then by port. A [`Topology`](crate::Topology) checks that the port is one
/// of the node's declaration when a wire that holds it is connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Port<P> {
    /// The node that has the port.
    pub node: NodeKey,
    /// The port, in the node's declaration.
    pub index: P,
}

impl<P: fmt::Display> fmt::Display for Port<P> {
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

    /// The same port, named as the wire end `Q` that holds it: an `AudioOutput` port as an
    /// `AudioSource`, for instance.
    #[must_use]
    pub fn end<Q>(self) -> Port<Q>
    where
        P: Into<Q>,
    {
        Port::new(self.node, self.index.into())
    }
}

/// A wire: from a source port to a sink port of one signal.
///
/// A wire is its two ports and nothing else: it has no gain, range, fade, delay or mode. A wire
/// starts at a source (an output or an in-place port) and ends at a sink (an input or an in-place
/// port); the variants name those types, so an audio port cannot be wired to an event port and a
/// wire cannot start at an input. Wires are ordered by signal, then by `from`, then by `to`.
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::Declaration;
/// use tutti_graph_spec::{NodeKey, Port, Wire};
/// use tutti_units::Latency;
///
/// let declaration = Declaration::new(Latency::ZERO)
///     .audio_output(ChannelMap::MONO)
///     .audio_mut(ChannelMap::MONO)
///     .build()?;
/// let [out] = declaration.audio_outputs().indices()?;
/// let [both] = declaration.audio_muts().indices()?;
/// let wire = Wire::audio(Port::new(NodeKey::new(1), out), Port::new(NodeKey::new(2), both));
/// assert_eq!(wire.to_string(), "audio output 0 of node 1 -> in-place audio 0 of node 2");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Wire {
    /// A wire of audio.
    Audio {
        /// The port the wire starts at.
        from: Port<AudioSource>,
        /// The port the wire ends at.
        to: Port<AudioSink>,
    },
    /// A wire of events.
    Event {
        /// The port the wire starts at.
        from: Port<EventSource>,
        /// The port the wire ends at.
        to: Port<EventSink>,
    },
}

impl Wire {
    /// An audio wire from `from` to `to`; each takes a port index or the wire end that holds it.
    #[must_use]
    pub fn audio<S: Into<AudioSource>, K: Into<AudioSink>>(from: Port<S>, to: Port<K>) -> Self {
        Self::Audio {
            from: Port::new(from.node, from.index.into()),
            to: Port::new(to.node, to.index.into()),
        }
    }

    /// An event wire from `from` to `to`; each takes a port index or the wire end that holds it.
    #[must_use]
    pub fn event<S: Into<EventSource>, K: Into<EventSink>>(from: Port<S>, to: Port<K>) -> Self {
        Self::Event {
            from: Port::new(from.node, from.index.into()),
            to: Port::new(to.node, to.index.into()),
        }
    }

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
