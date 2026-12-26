//! The names a [`Topology`](crate::Topology) is built from: node keys, ports and wires.

use core::fmt;
use tutti_graph_node::{AudioSink, AudioSource, EventSink, EventSource};

/// The number you give a node or an output, unique in one [`Topology`](crate::Topology).
///
/// The numeric order of keys is the graph's standard order. It decides the order in which wires
/// into one port are added up, and in which events from several wires are merged.
///
/// ```
/// use tutti_graph_spec::NodeKey;
///
/// assert!(NodeKey::new(9) < NodeKey::new(10));
/// assert_eq!(NodeKey::new(7).get(), 7);
/// assert_eq!(NodeKey::from(7).to_string(), "7");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeKey(u64);

impl NodeKey {
    /// Creates the key with the number `raw`. See [`NodeKey`] for an example.
    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the number of the key.
    ///
    /// See [`NodeKey`] for an example.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl From<u64> for NodeKey {
    fn from(raw: u64) -> Self {
        Self::new(raw)
    }
}

impl From<NodeKey> for u64 {
    fn from(key: NodeKey) -> Self {
        key.get()
    }
}

impl fmt::Display for NodeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// One port of one node: the node's key and the port's index.
///
/// `P` says what kind of port: an index such as [`AudioInput`](tutti_graph_node::AudioInput), or a
/// wire end such as [`AudioSource`]. Ports are ordered by node, then by port.
///
/// A [`Topology`](crate::Topology) checks that the node has the port when you connect a wire.
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::Declaration;
/// use tutti_graph_spec::{NodeKey, Port};
///
/// let out = Declaration::new().audio_output(ChannelMap::MONO);
/// let port = Port::new(NodeKey::new(3), out);
/// assert_eq!(port.to_string(), "audio output 0 of node 3");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Port<P> {
    /// The node that has the port.
    pub node: NodeKey,
    /// The port, as numbered in the node's declaration.
    pub index: P,
}

impl<P: fmt::Display> fmt::Display for Port<P> {
    /// Prints the port as `audio output 0 of node 3`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} of node {}", self.index, self.node)
    }
}

impl<P> Port<P> {
    /// Creates the port `index` of the node `node`. See [`Port`] for an example.
    #[must_use]
    pub const fn new(node: NodeKey, index: P) -> Self {
        Self { node, index }
    }

    /// Returns the same port, typed as the wire end `Q`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_graph_node::{AudioSource, Declaration};
    /// use tutti_graph_spec::{NodeKey, Port};
    ///
    /// let out = Declaration::new().audio_output(ChannelMap::MONO);
    /// let source: Port<AudioSource> = Port::new(NodeKey::new(1), out).to_end();
    /// assert_eq!(source.index, AudioSource::Output(out));
    /// ```
    #[must_use]
    pub fn to_end<Q>(self) -> Port<Q>
    where
        P: Into<Q>,
    {
        Port::new(self.node, self.index.into())
    }
}

/// A cable from a source port to a sink port, carrying audio or events.
///
/// A wire is its two ports and nothing else: no volume, delay or fade. It starts at a *source* (an
/// output or in-place port) and ends at a *sink* (an input or in-place port). The types make sure
/// that audio does not connect to events, and that no wire starts at an input.
///
/// Wires are ordered by audio or events, then by `from`, then by `to`.
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::Declaration;
/// use tutti_graph_spec::{NodeKey, Port, Wire};
///
/// let mut declaration = Declaration::new();
/// let out = declaration.audio_output(ChannelMap::MONO);
/// let both = declaration.audio_in_place(ChannelMap::MONO);
/// let wire = Wire::audio(Port::new(NodeKey::new(1), out), Port::new(NodeKey::new(2), both));
/// assert_eq!(wire.to_string(), "audio output 0 of node 1 -> in-place audio 0 of node 2");
/// assert_eq!(wire.endpoints(), (NodeKey::new(1), NodeKey::new(2)));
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
    /// Creates an audio wire from `from` to `to`.
    ///
    /// Each takes a port index or the wire end that holds it. See [`Wire`] for an example.
    #[must_use]
    pub fn audio<S: Into<AudioSource>, K: Into<AudioSink>>(from: Port<S>, to: Port<K>) -> Self {
        Self::Audio {
            from: from.to_end(),
            to: to.to_end(),
        }
    }

    /// Creates an event wire from `from` to `to`.
    ///
    /// Each takes a port index or the wire end that holds it. See [`Topology::event_rates`] for an
    /// example.
    ///
    /// [`Topology::event_rates`]: crate::Topology::event_rates
    #[must_use]
    pub fn event<S: Into<EventSource>, K: Into<EventSink>>(from: Port<S>, to: Port<K>) -> Self {
        Self::Event {
            from: from.to_end(),
            to: to.to_end(),
        }
    }

    /// Returns the node the wire leaves and the node it enters. See [`Wire`] for an example.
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
