//! The `Topology`: the structure of a graph, valid by construction.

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

/// The structure of a graph: the nodes with their declarations, the outputs with their channel
/// maps and the audio and event wires.
///
/// Its fields are private and only its edits change it, so every `Topology` is valid: every wire joins
/// two existing ports of equal channel maps, every key is unique and the wires form no cycle. An
/// edit that fails changes nothing. A `Topology` holds structure only: no gain, range, fade, mode, mix,
/// smoothing, delay or limit.
///
/// An *output* is the boundary of the graph: a key with one audio input port of a channel map, no
/// output port and no latency. It is reached by ordinary audio wires and its value is read after a
/// render. Nodes and outputs share one key space.
///
/// What follows from the structure is derived, never stored beside it: the order of the nodes
/// ([`topological_order`](Self::topological_order)), when each node's input arrives ([`timing`](Self::timing)) and the rate
/// of every event port ([`event_rates`](Self::event_rates)).
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::Declaration;
/// use tutti_graph_spec::{NodeKey, Port, Topology, Wire};
///
/// let mut topology = Topology::new();
/// let mut declaration = Declaration::new();
/// let from = declaration.audio_output(ChannelMap::STEREO);
/// topology.add_node(NodeKey::new(1), declaration)?;
/// let to = topology.add_output(NodeKey::new(2), ChannelMap::STEREO)?;
/// topology.connect(Wire::audio(Port::new(NodeKey::new(1), from), to))?;
/// assert_eq!(topology.wires().count(), 1);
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
    /// An empty `Topology`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The nodes with their declarations, in key order. Outputs are not among them.
    pub fn nodes(&self) -> impl ExactSizeIterator<Item = (NodeKey, &Declaration)> {
        self.nodes
            .iter()
            .map(|(&key, declaration)| (key, declaration))
    }

    /// The outputs with their declarations, in key order. An output's declaration has one audio
    /// input of its channel map and nothing else.
    pub fn outputs(&self) -> impl ExactSizeIterator<Item = (NodeKey, &Declaration)> {
        self.outputs
            .iter()
            .map(|(&key, declaration)| (key, declaration))
    }

    /// The declaration of the node or output `node`.
    #[must_use]
    pub fn declaration(&self, node: NodeKey) -> Option<&Declaration> {
        self.nodes.get(&node).or_else(|| self.outputs.get(&node))
    }

    /// Whether `node` is an output.
    #[must_use]
    pub fn is_output(&self, node: NodeKey) -> bool {
        self.outputs.contains_key(&node)
    }

    /// The keys of the nodes and of the outputs together, in key order.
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

    /// The wires, audio first and then events, each ordered by `(from, to)`.
    pub fn wires(&self) -> impl Iterator<Item = Wire> {
        self.wires.iter().copied()
    }

    /// Whether the `Topology` holds `wire`.
    #[must_use]
    pub fn contains_wire(&self, wire: Wire) -> bool {
        self.wires.contains(&wire)
    }

    /// The sources wired to the audio sink `port`, in the order a sum adds them: by node, then by
    /// port. A port that does not exist or has no wire gives none. `port` is an input or in-place
    /// port, or the `AudioSink` that holds one.
    pub fn audio_sources<P: Into<AudioSink>>(
        &self,
        port: Port<P>,
    ) -> impl Iterator<Item = Port<AudioSource>> {
        self.index.audio_sources(port.to_end())
    }

    /// The sources wired to the event sink `port`, in the order a merge takes them: by node, then
    /// by port. A port that does not exist or has no wire gives none. `port` is an input or in-place
    /// port, or the `EventSink` that holds one.
    pub fn event_sources<P: Into<EventSink>>(
        &self,
        port: Port<P>,
    ) -> impl Iterator<Item = Port<EventSource>> {
        self.index.event_sources(port.to_end())
    }

    /// The nodes and outputs in an order in which every wire goes forward, the smallest key first
    /// among those whose wires in all come from earlier keys.
    ///
    /// It is the one topological order of the graph: the timing and the event rates are computed
    /// in it, and two graphs with the same structure give the same order. Kahn's algorithm over the
    /// links between nodes, O((V + E) log V).
    #[must_use]
    pub fn topological_order(&self) -> &[NodeKey] {
        self.order
            .0
            .get_or_init(|| self.index.order(self.node_keys()).into())
    }

    /// When the input of each node and output arrives, and when the outputs line up.
    ///
    /// The arrival `a(n)` of a node is the largest, over the wires into it, of the arrival of the
    /// wire's source plus that source's latency, or 0 with no wire in. The alignment is the largest
    /// arrival of an output. Both are counted in `u64` frames: a latency is at most `2^32 − 1`
    /// frames, so no path of fewer than `2^32` nodes overflows.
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

    /// The rate of every event port, with the draining wires of `lifetimes`: what arrives at each
    /// sink and what leaves each source.
    ///
    /// The rate of a sink is the sum of the rates of the sources wired to it and of the draining wires
    /// into it; a source's rate is what its node states, applied to the rates of the node's sinks
    /// ([`Declaration::event_rate`]), plus the releases of its final call
    /// ([`Declaration::final_call`]). One pass in [`topological_order`](Self::topological_order).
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

    /// Adds the node `node` with the declaration its `prepare` returned.
    ///
    /// # Errors
    ///
    /// [`EditError::DuplicateNode`] when `node` is already a node or an output. The `Topology` is
    /// unchanged on an error.
    pub fn add_node(&mut self, node: NodeKey, declaration: Declaration) -> Result<(), EditError> {
        if self.declaration(node).is_some() {
            return Err(EditError::DuplicateNode(node));
        }
        self.order = OrderCache::default();
        self.nodes.insert(node, declaration);
        Ok(())
    }

    /// Adds the output `node` of channel map `map` and returns its input port.
    ///
    /// # Errors
    ///
    /// [`EditError::DuplicateNode`] when `node` is already a node or an output. The `Topology` is
    /// unchanged on an error.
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

    /// Removes the node or output `node` and every wire that touches it.
    ///
    /// # Errors
    ///
    /// [`EditError::UnknownNode`] when `node` is neither. The `Topology` is unchanged on an error.
    pub fn remove(&mut self, node: NodeKey) -> Result<(), EditError> {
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
        for wire in touching {
            self.remove_wire(wire);
        }
        Ok(())
    }

    /// Adds `wire`.
    ///
    /// The checks run in this order, and the first that fails is the error: both nodes exist, both
    /// ports exist (the source first), an audio wire joins equal channel maps, the wire is new, and
    /// it closes no cycle. The cycle test is a search from the wire's target node for its source
    /// node over the wires, O(V + E). A wire from an in-place port of a node to an in-place port of
    /// the same node is a cycle.
    ///
    /// No limit is checked here: a sum of event wires has the sum of their rates, and memory is the
    /// editor's to bound.
    ///
    /// # Errors
    ///
    /// [`EditError::UnknownNode`], [`EditError::UnknownPort`], [`EditError::ChannelMismatch`],
    /// [`EditError::DuplicateWire`] or [`EditError::Cycle`]. The `Topology` is unchanged on an error.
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
    /// [`EditError::UnknownNode`] or [`EditError::UnknownPort`] when the wire names a node or port
    /// that does not exist: a wire that could never have been connected is refused by name, not
    /// answered `false`.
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
