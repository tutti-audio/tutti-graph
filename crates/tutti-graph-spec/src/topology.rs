//! The [`Topology`]: the structure of a graph, always valid.

pub(crate) mod ends;
mod error;
mod index;

use crate::lifetime::{DrainingWire, Lifetimes};
use crate::rates::EventRates;
use crate::timing::Timing;
use crate::wire::{NodeKey, Port, Wire};
use index::TopologyIndex;
use std::collections::{BTreeMap, BTreeSet};
use tutti_buffers::ChannelMap;
use tutti_graph_node::{AudioInput, AudioSink, AudioSource, Declaration, EventSink, EventSource};
use tutti_units::Latency;

pub use error::EditError;

/// A graph as data: its nodes, its outputs and the wires between their ports.
///
/// Only its methods change it, and they refuse what would break it. So every `Topology` is valid:
///
/// - each key is used once;
/// - each wire joins two ports that exist, with equal channel maps for audio;
/// - the wires form no loop.
///
/// A refused edit changes nothing. No memory or delay limit is checked here.
///
/// An *output* is where sound leaves the graph: a key with one audio input, no output port and no
/// latency. Wires reach it as they reach a node. Nodes and outputs share one set of keys.
///
/// The order of the nodes, their timing and their event rates are worked out from the wires, never
/// stored beside them.
///
/// # Examples
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::Declaration;
/// use tutti_graph_spec::{NodeKey, Port, Topology, Wire};
///
/// let mut graph = Topology::new();
/// let mut declaration = Declaration::new();
/// let from = declaration.audio_output(ChannelMap::STEREO);
/// graph.add_node(NodeKey::new(1), declaration)?;
/// let to = graph.add_output(NodeKey::new(2), ChannelMap::STEREO)?;
/// graph.connect(Wire::audio(Port::new(NodeKey::new(1), from), to))?;
///
/// assert_eq!(graph.wires().count(), 1);
/// assert!(graph.is_output(NodeKey::new(2)));
/// graph.remove(NodeKey::new(1))?;
/// assert_eq!(graph.wires().count(), 0); // Its wires went with it.
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Topology {
    nodes: BTreeMap<NodeKey, Declaration>,
    /// The declaration of an output: one audio input of its map.
    outputs: BTreeMap<NodeKey, Declaration>,
    wires: BTreeSet<Wire>,
    /// What is derived from the wires: updated with them, in `add_wire` and `remove_wire`.
    index: TopologyIndex,
    /// [`topological_order`](Self::topological_order), made on first use and dropped by every edit.
    order: OrderCache,
}

/// The order of a `Topology`, kept until an edit. It is derived from the structure, so it takes no
/// part in equality.
#[derive(Clone, Debug, Default)]
struct OrderCache(std::sync::OnceLock<std::sync::Arc<[NodeKey]>>);

impl Eq for OrderCache {}

impl PartialEq for OrderCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// The releases of the final call of the node of `declaration`: none for a node with no final call.
fn releases(declaration: &Declaration) -> tutti_graph_node::Rate {
    declaration
        .final_call()
        .map_or(tutti_graph_node::Rate::ZERO, Into::into)
}

impl Topology {
    /// Creates an empty graph.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the nodes with their declarations, in key order. Outputs are not among them.
    pub fn nodes(&self) -> impl ExactSizeIterator<Item = (NodeKey, &Declaration)> {
        self.nodes
            .iter()
            .map(|(&key, declaration)| (key, declaration))
    }

    /// Returns the outputs with their declarations, in key order.
    ///
    /// An output's declaration has one audio input of its channel map and nothing else.
    pub fn outputs(&self) -> impl ExactSizeIterator<Item = (NodeKey, &Declaration)> {
        self.outputs
            .iter()
            .map(|(&key, declaration)| (key, declaration))
    }

    /// Returns the declaration of a node or output, or `None` if the key is not used.
    ///
    /// See [`Topology`] for an example of adding one.
    #[must_use]
    pub fn declaration(&self, node: NodeKey) -> Option<&Declaration> {
        self.nodes.get(&node).or_else(|| self.outputs.get(&node))
    }

    /// Returns whether `node` is an output. See [`Topology`] for an example.
    #[must_use]
    pub fn is_output(&self, node: NodeKey) -> bool {
        self.outputs.contains_key(&node)
    }

    /// Returns the keys of the nodes and outputs together, in key order.
    pub fn node_keys(&self) -> impl Iterator<Item = NodeKey> {
        // Two sorted maps of distinct keys: merging them keeps the order.
        let mut nodes = self.nodes.keys().copied().peekable();
        let mut outputs = self.outputs.keys().copied().peekable();
        std::iter::from_fn(move || match (nodes.peek(), outputs.peek()) {
            (Some(node), Some(output)) if output < node => outputs.next(),
            (Some(_), _) => nodes.next(),
            (None, _) => outputs.next(),
        })
    }

    /// Returns the wires: audio first and then events, each ordered by `(from, to)`.
    pub fn wires(&self) -> impl Iterator<Item = Wire> {
        self.wires.iter().copied()
    }

    /// Returns whether the graph has `wire`.
    ///
    /// See [`disconnect`](Self::disconnect) for an example.
    #[must_use]
    pub fn contains_wire(&self, wire: Wire) -> bool {
        self.wires.contains(&wire)
    }

    /// Returns the sources wired to an audio sink, in the order a sum adds them: by node, then
    /// port.
    ///
    /// A port that does not exist, or has no wire, gives none.
    ///
    /// # Examples
    ///
    /// Two sources into one output are added up:
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_graph_node::{AudioSource, Declaration};
    /// use tutti_graph_spec::{NodeKey, Port, Topology, Wire};
    ///
    /// let mut declaration = Declaration::new();
    /// let out = declaration.audio_output(ChannelMap::MONO);
    /// let mut graph = Topology::new();
    /// graph.add_node(NodeKey::new(2), declaration.clone())?;
    /// graph.add_node(NodeKey::new(1), declaration)?;
    /// let sink = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
    /// graph.connect(Wire::audio(Port::new(NodeKey::new(2), out), sink))?;
    /// graph.connect(Wire::audio(Port::new(NodeKey::new(1), out), sink))?;
    ///
    /// let keys: Vec<u64> = graph.audio_sources(sink).map(|port| port.node.get()).collect();
    /// assert_eq!(keys, [1, 2]); // Key order, not the order they were connected.
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn audio_sources<P: Into<AudioSink>>(
        &self,
        port: Port<P>,
    ) -> impl Iterator<Item = Port<AudioSource>> {
        self.index.audio_sources(port.to_end())
    }

    /// Returns the sources wired to an event sink, in the order a merge takes them: by node, then
    /// port.
    ///
    /// A port that does not exist, or has no wire, gives none. See
    /// [`event_rates`](Self::event_rates) for an example of wiring events.
    pub fn event_sources<P: Into<EventSink>>(
        &self,
        port: Port<P>,
    ) -> impl Iterator<Item = Port<EventSource>> {
        self.index.event_sources(port.to_end())
    }

    /// Returns the nodes and outputs in an order in which every wire goes forward.
    ///
    /// Among nodes that are ready, the smallest key comes first. So two graphs with the same
    /// structure give the same order. It is kept until the next edit.
    ///
    /// See the [crate page](crate#examples) for an example.
    ///
    /// # Algorithm
    ///
    /// Kahn's algorithm over the links between nodes, in O((V + E) log V).
    #[must_use]
    pub fn topological_order(&self) -> &[NodeKey] {
        self.order
            .0
            .get_or_init(|| self.index.order(self.node_keys()).into())
    }

    /// Returns when the sound reaches each node and output, and the delay each wire needs.
    ///
    /// The *arrival* at a node is the largest total latency of any path into it, and 0 with no wire
    /// in. The *alignment* is the largest arrival at an output. Frames are counted in `u64`, and a
    /// latency is at most `2^32 − 1`, so a path of fewer than `2^32` nodes cannot overflow.
    ///
    /// # Examples
    ///
    /// A sound goes to the output twice: once directly and once through a node that is 64 frames
    /// late. The direct wire needs a delay of 64 frames:
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_graph_node::Declaration;
    /// use tutti_graph_spec::{NodeKey, Port, Site, Topology, Wire};
    /// use tutti_units::{Latency, Samples};
    ///
    /// let mut source = Declaration::new();
    /// let out = source.audio_output(ChannelMap::MONO);
    /// let mut late = Declaration::new();
    /// late.set_latency(Latency::new(Samples::new(64)).unwrap());
    /// let late_in = late.audio_input(ChannelMap::MONO);
    /// let late_out = late.audio_output(ChannelMap::MONO);
    ///
    /// let mut graph = Topology::new();
    /// graph.add_node(NodeKey::new(1), source)?;
    /// graph.add_node(NodeKey::new(2), late)?;
    /// let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
    /// let direct = Wire::audio(Port::new(NodeKey::new(1), out), speaker);
    /// graph.connect(direct)?;
    /// graph.connect(Wire::audio(Port::new(NodeKey::new(1), out), Port::new(NodeKey::new(2), late_in)))?;
    /// graph.connect(Wire::audio(Port::new(NodeKey::new(2), late_out), speaker))?;
    ///
    /// let timing = graph.timing();
    /// assert_eq!(timing.alignment().get(), Samples::new(64));
    /// assert_eq!(timing.arrival(NodeKey::new(3)).map(|a| a.get()), Some(Samples::new(64)));
    /// assert_eq!(timing.slack(Site::Wire(direct)), Some(Samples::new(64)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn timing(&self) -> Timing {
        let latency_of = |node: NodeKey| {
            self.nodes
                .get(&node)
                .map_or(Latency::ZERO, Declaration::latency)
        };
        let mut arrival: BTreeMap<NodeKey, u64> = BTreeMap::new();
        for &node in self.topological_order() {
            let arrival_frames = self
                .index
                .predecessors(node)
                .map(|source| crate::timing::arrival_after(arrival[&source], latency_of(source)))
                .max()
                .unwrap_or(0);
            arrival.insert(node, arrival_frames);
        }
        let latency = self
            .nodes
            .iter()
            .chain(&self.outputs)
            .map(|(&node, declaration)| (node, declaration.latency()))
            .collect();
        let alignment = self
            .outputs
            .keys()
            .map(|output| arrival[output])
            .max()
            .unwrap_or(0);
        Timing::new(arrival, latency, alignment)
    }

    /// Returns the rate of every event port: what arrives at each sink and what leaves each source.
    ///
    /// A sink's rate is the sum of the rates of its wires and of the draining wires of `lifetimes`
    /// into it. A source's rate is what its node states
    /// ([`Declaration::event_rate`]), plus the releases of its
    /// [final call](Declaration::final_call).
    ///
    /// # Examples
    ///
    /// A node that turns each note into three, fed by a node that sends 4 a block:
    ///
    /// ```
    /// use tutti_graph_node::{Declaration, FixedRate, Rate, RelativeRate};
    /// use tutti_graph_spec::{Lifetimes, NodeKey, Port, Topology, Wire};
    ///
    /// let mut notes = Declaration::new();
    /// let out = notes.event_output(FixedRate::new(4).unwrap());
    /// let mut chord = Declaration::new();
    /// let chord_in = chord.event_input();
    /// let chord_out = chord.event_output(RelativeRate::new(FixedRate::ZERO).with_term(chord_in, 3));
    ///
    /// let mut graph = Topology::new();
    /// graph.add_node(NodeKey::new(1), notes)?;
    /// graph.add_node(NodeKey::new(2), chord)?;
    /// let (from, to) = (Port::new(NodeKey::new(1), out), Port::new(NodeKey::new(2), chord_in));
    /// graph.connect(Wire::event(from, to))?;
    /// assert_eq!(graph.event_sources(to).count(), 1);
    ///
    /// let rates = graph.event_rates(&Lifetimes::new());
    /// assert_eq!(rates.sink(to), Some(Rate::new(4)));
    /// assert_eq!(rates.source(Port::new(NodeKey::new(2), chord_out)), Some(Rate::new(12)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn event_rates(&self, lifetimes: &Lifetimes) -> EventRates {
        let mut rates = EventRates::default();
        for &node in self.topological_order() {
            let Some(declaration) = self.nodes.get(&node) else {
                continue;
            };
            for sink in ends::event_sinks(declaration) {
                let port = Port::new(node, sink);
                let arriving = self
                    .index
                    .event_sources(port)
                    .map(|source| rates.source(source).unwrap_or_default())
                    .chain(lifetimes.draining_into(port).map(DrainingWire::rate))
                    .fold(Default::default(), tutti_graph_node::Rate::saturating_add);
                rates.insert_sink(port, arriving);
            }
            for source in ends::event_sources(declaration) {
                let leaving = declaration
                    .event_rate(source, |sink| {
                        rates.sink(Port::new(node, sink)).unwrap_or_default()
                    })
                    .unwrap_or_default()
                    .saturating_add(releases(declaration));
                let port = Port::new(node, source);
                rates.insert_source(port, leaving);
            }
        }
        rates
    }

    /// Adds a node, with the declaration its `prepare` returned. See [`Topology`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`EditError::DuplicateNode`] if the key is already a node or an output.
    pub fn add_node(&mut self, node: NodeKey, declaration: Declaration) -> Result<(), EditError> {
        if self.declaration(node).is_some() {
            return Err(EditError::DuplicateNode(node));
        }
        self.order = OrderCache::default();
        self.nodes.insert(node, declaration);
        Ok(())
    }

    /// Adds an output with the channels of `map`, and returns its input port.
    ///
    /// See [`Topology`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`EditError::DuplicateNode`] if the key is already a node or an output.
    pub fn add_output(
        &mut self,
        node: NodeKey,
        map: ChannelMap,
    ) -> Result<Port<AudioInput>, EditError> {
        if self.declaration(node).is_some() {
            return Err(EditError::DuplicateNode(node));
        }
        let (declaration, input) = ends::output_declaration(map);
        self.order = OrderCache::default();
        self.outputs.insert(node, declaration);
        Ok(Port::new(node, input))
    }

    /// Removes a node or output, and every wire that touches it. See [`Topology`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`EditError::UnknownNode`] if the key is neither.
    pub fn remove(&mut self, node: NodeKey) -> Result<(), EditError> {
        self.remove_with_wires(node).map(drop)
    }

    /// Removes a node or output as [`remove`](Self::remove) does, and returns the wires that went
    /// with it.
    ///
    /// # Errors
    ///
    /// Returns [`EditError::UnknownNode`] if the key is neither.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_graph_node::Declaration;
    /// use tutti_graph_spec::{NodeKey, Port, Topology, Wire};
    ///
    /// let mut declaration = Declaration::new();
    /// let out = declaration.audio_output(ChannelMap::MONO);
    /// let mut graph = Topology::new();
    /// graph.add_node(NodeKey::new(1), declaration)?;
    /// let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
    /// let wire = Wire::audio(Port::new(NodeKey::new(1), out), speaker);
    /// graph.connect(wire)?;
    ///
    /// assert_eq!(graph.remove_with_wires(NodeKey::new(1))?, [wire]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn remove_with_wires(&mut self, node: NodeKey) -> Result<Vec<Wire>, EditError> {
        if self.nodes.remove(&node).is_none() && self.outputs.remove(&node).is_none() {
            return Err(EditError::UnknownNode(node));
        }
        self.order = OrderCache::default();
        let touching: Vec<Wire> = self
            .wires
            .iter()
            .copied()
            .filter(|wire| {
                let (from, to) = wire.endpoints();
                from == node || to == node
            })
            .collect();
        for &wire in &touching {
            self.remove_wire(wire);
        }
        Ok(touching)
    }

    /// Adds `wire`.
    ///
    /// Checks run in this order, and the first that fails is the error: both nodes exist, both
    /// ports exist (the source first), an audio wire joins equal channel maps, the wire is new, and
    /// it closes no loop. A wire from a node's in-place port to an in-place port of the same node
    /// is a loop. The loop check searches the wires, in O(V + E).
    ///
    /// No limit on the number of events is checked: the rates of wires into one port add up, and
    /// bounding memory is the caller's job.
    ///
    /// # Errors
    ///
    /// Returns [`EditError::UnknownNode`], [`EditError::UnknownPort`],
    /// [`EditError::ChannelMismatch`], [`EditError::DuplicateWire`] or [`EditError::Cycle`]. The
    /// graph is unchanged.
    ///
    /// # Examples
    ///
    /// A mono output does not take a stereo source:
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_graph_node::Declaration;
    /// use tutti_graph_spec::{EditError, NodeKey, Port, Topology, Wire};
    ///
    /// let mut declaration = Declaration::new();
    /// let out = declaration.audio_output(ChannelMap::STEREO);
    /// let mut graph = Topology::new();
    /// graph.add_node(NodeKey::new(1), declaration)?;
    /// let mono = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
    /// let wire = Wire::audio(Port::new(NodeKey::new(1), out), mono);
    /// assert!(matches!(graph.connect(wire), Err(EditError::ChannelMismatch { .. })));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn connect(&mut self, wire: Wire) -> Result<(), EditError> {
        self.check_ports(wire)?;
        if self.contains_wire(wire) {
            return Err(EditError::DuplicateWire(wire));
        }
        let (source, target) = wire.endpoints();
        if self.index.reaches(target, source) {
            return Err(EditError::Cycle(wire));
        }
        self.order = OrderCache::default();
        self.index.add_wire(wire);
        self.wires.insert(wire);
        Ok(())
    }

    /// Removes `wire`, and returns whether it was there.
    ///
    /// # Errors
    ///
    /// Returns [`EditError::UnknownNode`] or [`EditError::UnknownPort`] if the wire names a node or
    /// port that does not exist. Such a wire could never have been connected, so it is an error
    /// rather than `false`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelMap;
    /// use tutti_graph_node::Declaration;
    /// use tutti_graph_spec::{NodeKey, Port, Topology, Wire};
    ///
    /// let mut declaration = Declaration::new();
    /// let out = declaration.audio_output(ChannelMap::MONO);
    /// let mut graph = Topology::new();
    /// graph.add_node(NodeKey::new(1), declaration)?;
    /// let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
    /// let wire = Wire::audio(Port::new(NodeKey::new(1), out), speaker);
    ///
    /// graph.connect(wire)?;
    /// assert!(graph.contains_wire(wire));
    /// assert_eq!(graph.disconnect(wire), Ok(true));
    /// assert_eq!(graph.disconnect(wire), Ok(false));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use = "a refused disconnect is an error, and `false` says the wire was not there"]
    pub fn disconnect(&mut self, wire: Wire) -> Result<bool, EditError> {
        self.check_ports(wire)?;
        Ok(self.remove_wire(wire))
    }

    /// Checks that both ends of `wire` exist and that an audio wire joins equal channel maps.
    fn check_ports(&self, wire: Wire) -> Result<(), EditError> {
        let (source_node, target_node) = wire.endpoints();
        let source = self
            .declaration(source_node)
            .ok_or(EditError::UnknownNode(source_node))?;
        let target = self
            .declaration(target_node)
            .ok_or(EditError::UnknownNode(target_node))?;
        match wire {
            Wire::Audio { from, to } => {
                let from_map = ends::audio_source_map(source, from.index)
                    .ok_or_else(|| ends::unknown_port(source_node, source, from.index))?;
                let to_map = ends::audio_sink_map(target, to.index)
                    .ok_or_else(|| ends::unknown_port(target_node, target, to.index))?;
                if from_map != to_map {
                    return Err(EditError::ChannelMismatch {
                        from: Box::new(*from_map),
                        to: Box::new(*to_map),
                    });
                }
            }
            Wire::Event { from, to } => {
                if !ends::has_event_source(source, from.index) {
                    return Err(ends::unknown_port(source_node, source, from.index));
                }
                if !ends::has_event_sink(target, to.index) {
                    return Err(ends::unknown_port(target_node, target, to.index));
                }
            }
        }
        Ok(())
    }

    /// Removes `wire` and its entries in the index, and returns whether it was there.
    fn remove_wire(&mut self, wire: Wire) -> bool {
        let was_there = self.wires.remove(&wire);
        if was_there {
            self.order = OrderCache::default();
            self.index.remove_wire(wire);
        }
        was_there
    }
}
