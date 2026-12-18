//! The `Graph`: the structure of a graph, valid by construction.

mod error;
mod index;

use crate::wire::{NodeKey, Port, Wire};
use index::GraphIndex;
use std::collections::{BTreeMap, BTreeSet};
use tutti_buffers::ChannelMap;
use tutti_graph_node::{
    Arrival, AudioInput, AudioOutput, Declaration, EventCapacity, EventInput, EventOutput,
    PortIndex, PortKind,
};
use tutti_units::{Latency, Samples};

pub use error::EditError;

/// The latency budget: 10 s at 192 kHz, the highest rate the units name
/// ([`SampleRate::HZ_192000`](tutti_units::SampleRate::HZ_192000)), which is 1 920 000 frames.
///
/// One figure bounds both what a node states and what a path adds up to, so it is named for the
/// quantity it bounds, as `MAX_PORTS_PER_KIND` is. [`Graph::add_node`] refuses a node that states more with
/// [`EditError::NodeLatency`]. The arrival `a(n)` of every node and output (the largest latency summed
/// over the paths into it, which does not include the node's own latency) is at most this, and
/// [`Graph::connect`] refuses a wire that would break that with [`EditError::PathLatency`]. A delay
/// is the difference of two arrivals or an arrival less one, so no delay in a plan is longer; the
/// verifier requires each delay to have exactly that length
/// ([`VerifyError::DelayLength`](crate::VerifyError::DelayLength)).
/// Nothing clamps.
///
/// ```
/// use tutti_graph_spec::MAX_LATENCY;
///
/// assert_eq!(MAX_LATENCY.samples().get(), 10 * 192_000);
/// ```
pub const MAX_LATENCY: Latency = Latency::new(Samples::new(10 * 192_000));

/// The structure of a graph: the nodes with their declarations, the outputs with their channel
/// maps and the audio and event wires.
///
/// Its fields are private and only its edits change it, so every `Graph` is valid: every wire joins
/// two existing ports of equal channel maps, every key is unique and the wires form no cycle. An
/// edit that fails changes nothing. A `Graph` holds structure only: no gain, range, fade, mode, mix,
/// smoothing or delay.
///
/// An *output* is the boundary of the graph: a key with one audio input port of a channel map, no
/// output port and no latency. It is reached by ordinary audio wires and its value is read after a
/// render. Nodes and outputs share one key space.
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::Declaration;
/// use tutti_graph_spec::{Graph, NodeKey, Port, Wire};
/// use tutti_units::Latency;
///
/// let mut graph = Graph::new();
/// let source = Declaration::new(Latency::ZERO).audio_output(ChannelMap::STEREO).build()?;
/// let [from] = source.audio_outputs().indices()?;
/// graph.add_node(NodeKey::new(1), source)?;
/// let to = graph.add_output(NodeKey::new(2), ChannelMap::STEREO)?;
/// graph.connect(Wire::Audio { from: Port::new(NodeKey::new(1), from), to })?;
/// assert_eq!(graph.wires().count(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    nodes: BTreeMap<NodeKey, Declaration>,
    /// The declaration of an output: one audio input of its map.
    outputs: BTreeMap<NodeKey, Declaration>,
    wires: BTreeSet<Wire>,
    /// What is derived from the wires: updated with them, in `add_wire` and `remove_wire`.
    index: GraphIndex,
}

impl Graph {
    /// An empty `Graph`.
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

    /// The wires, audio first and then events, each ordered by `(from, to)`.
    pub fn wires(&self) -> impl Iterator<Item = Wire> {
        self.wires.iter().copied()
    }

    /// The output ports wired to the audio input port `port`, in the order a sum adds them: by
    /// source port, that is by node and then by index. A port that does not exist or has no wire
    /// gives none.
    pub fn audio_sources(&self, port: Port<AudioInput>) -> impl Iterator<Item = Port<AudioOutput>> {
        self.index.audio_sources(port)
    }

    /// The output ports wired to the event input port `port`, in the order a sum merges them: by
    /// source port, that is by node and then by index. A port that does not exist or has no wire
    /// gives none.
    pub fn event_sources(&self, port: Port<EventInput>) -> impl Iterator<Item = Port<EventOutput>> {
        self.index.event_sources(port)
    }

    /// The keys of the nodes and of the outputs together, in node order: the order of the node
    /// index, with the outputs among it.
    pub fn node_keys(&self) -> impl Iterator<Item = NodeKey> {
        let mut keys: Vec<NodeKey> = self
            .nodes
            .keys()
            .chain(self.outputs.keys())
            .copied()
            .collect();
        keys.sort_unstable();
        keys.into_iter()
    }

    /// Whether the `Graph` holds `wire`.
    #[must_use]
    pub fn contains_wire(&self, wire: Wire) -> bool {
        self.wires.contains(&wire)
    }

    /// The arrival `a(n)` of every node and output: the largest, over the wires into it, of the
    /// arrival of the wire's source plus that node's latency, or 0 with no wire in. An output
    /// states no latency.
    ///
    /// One postorder pass over the graph, each node visited once: O(V + E). [`connect`](Self::connect)
    /// reads the arrival of one node through the same walk. No arrival is past [`MAX_LATENCY`].
    #[must_use]
    pub fn arrivals(&self) -> BTreeMap<NodeKey, Arrival> {
        self.index
            .arrivals(self.node_keys(), &self.nodes)
            .into_iter()
            .map(|(node, frames)| (node, Arrival::new(Samples::new(frames))))
            .collect()
    }

    /// Adds the node `node` with the declaration its `prepare` returned.
    ///
    /// # Errors
    ///
    /// [`EditError::DuplicateNode`] when `node` is already a node or an output, and
    /// [`EditError::NodeLatency`] when the stated latency is past [`MAX_LATENCY`]. The node key is
    /// checked first. The `Graph` is unchanged on an error.
    pub fn add_node(&mut self, node: NodeKey, declaration: Declaration) -> Result<(), EditError> {
        if self.declaration(node).is_some() {
            return Err(EditError::DuplicateNode(node));
        }
        let latency = declaration.latency();
        if latency > MAX_LATENCY {
            return Err(EditError::NodeLatency { node, latency });
        }
        self.nodes.insert(node, declaration);
        Ok(())
    }

    /// Adds the output `node` of channel map `map` and returns its input port.
    ///
    /// # Errors
    ///
    /// [`EditError::DuplicateNode`] when `node` is already a node or an output. The `Graph` is unchanged on an
    /// error.
    pub fn add_output(
        &mut self,
        node: NodeKey,
        map: ChannelMap,
    ) -> Result<Port<AudioInput>, EditError> {
        if self.declaration(node).is_some() {
            return Err(EditError::DuplicateNode(node));
        }
        let declaration = output_declaration(map);
        let input = only_audio_input(&declaration);
        self.outputs.insert(node, declaration);
        Ok(Port::new(node, input))
    }

    /// Removes the node or output `node` and every wire that touches it.
    ///
    /// # Errors
    ///
    /// [`EditError::UnknownNode`] when `node` is neither.
    pub fn remove(&mut self, node: NodeKey) -> Result<(), EditError> {
        if self.nodes.remove(&node).is_none() && self.outputs.remove(&node).is_none() {
            return Err(EditError::UnknownNode(node));
        }
        let wires_at_node: Vec<Wire> = self
            .wires
            .iter()
            .copied()
            .filter(|wire| {
                let (from, to) = wire.endpoints();
                from == node || to == node
            })
            .collect();
        for wire in wires_at_node {
            self.remove_wire(wire);
        }
        Ok(())
    }

    /// Adds `wire`.
    ///
    /// The checks run in this order, and the first that fails is the error: both nodes exist, both
    /// ports exist (the output port first), an audio wire joins equal channel maps, the wire is new,
    /// it closes no cycle, an event wire leaves the sum at its input port within
    /// [`EventCapacity::MAX`], and no arrival downstream of the wire passes [`MAX_LATENCY`]. The cycle
    /// test is a search from the wire's target node for its source node over the wires, in time
    /// linear in the nodes and wires. An event wire closes a cycle with audio wires too.
    ///
    /// The latency test adds the largest arrival into the wire's source node and that node's own
    /// latency to the largest sum of latencies along a path leaving the target node. Every arrival
    /// before the edit is within the budget, so this sum alone says whether the edit keeps them so.
    /// It walks the nodes upstream of the source and downstream of the target, each once, and no
    /// other: O(V' + E') over those nodes and the wires between them, never the whole graph, and
    /// nothing is stored between edits. It is the walk [`arrivals`](Self::arrivals) makes for all
    /// the nodes at once.
    ///
    /// # Errors
    ///
    /// [`EditError::UnknownNode`], [`EditError::UnknownPort`], [`EditError::ChannelMismatch`],
    /// [`EditError::DuplicateWire`], [`EditError::Cycle`], [`EditError::EventSumCapacity`] or
    /// [`EditError::PathLatency`]. The `Graph` is unchanged on an error.
    pub fn connect(&mut self, wire: Wire) -> Result<(), EditError> {
        self.check_ports_exist(wire)?;
        self.check_channel_maps_equal(wire)?;
        if self.contains_wire(wire) {
            return Err(EditError::DuplicateWire(wire));
        }
        let (source_node, target_node) = wire.endpoints();
        if self.index.reaches(target_node, source_node) {
            return Err(EditError::Cycle(wire));
        }
        if let Wire::Event { from, to } = wire {
            self.check_event_sum_capacity(wire, from, to)?;
        }
        self.check_path_latency(wire, source_node, target_node)?;
        self.add_wire(wire);
        Ok(())
    }

    /// Removes `wire` and reports whether it was there: `Ok(false)` is a wire that this `Graph`
    /// does not hold between two ports that exist.
    ///
    /// # Errors
    ///
    /// [`EditError::UnknownNode`] when either end names a node or output that is not in the
    /// `Graph`, and [`EditError::UnknownPort`] when a port is past the node's ports of its kind
    /// (the output port first). The `Graph` is unchanged on an error.
    #[must_use = "a refused disconnect is an error, and `false` says the wire was not there"]
    pub fn disconnect(&mut self, wire: Wire) -> Result<bool, EditError> {
        self.check_ports_exist(wire)?;
        Ok(self.remove_wire(wire))
    }

    /// Checks that both nodes of `wire` exist and both ports exist, the output port first.
    fn check_ports_exist(&self, wire: Wire) -> Result<(), EditError> {
        let (source_node, target_node) = wire.endpoints();
        let source = self
            .declaration(source_node)
            .ok_or(EditError::UnknownNode(source_node))?;
        let target = self
            .declaration(target_node)
            .ok_or(EditError::UnknownNode(target_node))?;
        match wire {
            Wire::Audio { from, to } => {
                let outputs = source.audio_outputs();
                if outputs.get(from.index).is_none() {
                    return Err(unknown_port(
                        from.node,
                        PortKind::AudioOutput,
                        from.index,
                        outputs.len(),
                    ));
                }
                let inputs = target.audio_inputs();
                if inputs.get(to.index).is_none() {
                    return Err(unknown_port(
                        to.node,
                        PortKind::AudioInput,
                        to.index,
                        inputs.len(),
                    ));
                }
            }
            Wire::Event { from, to } => {
                let outputs = source.event_outputs();
                if outputs.get(from.index).is_none() {
                    return Err(unknown_port(
                        from.node,
                        PortKind::EventOutput,
                        from.index,
                        outputs.len(),
                    ));
                }
                let inputs = target.event_inputs();
                if inputs.get(to.index).is_none() {
                    return Err(unknown_port(
                        to.node,
                        PortKind::EventInput,
                        to.index,
                        inputs.len(),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Checks that an audio `wire` joins ports of equal channel maps. An event wire has none. The
    /// ports exist: [`check_ports_exist`](Self::check_ports_exist) ran first.
    fn check_channel_maps_equal(&self, wire: Wire) -> Result<(), EditError> {
        let Wire::Audio { from, to } = wire else {
            return Ok(());
        };
        let from_map = self
            .declaration(from.node)
            .and_then(|declaration| declaration.audio_outputs().get(from.index));
        let to_map = self
            .declaration(to.node)
            .and_then(|declaration| declaration.audio_inputs().get(to.index));
        match (from_map, to_map) {
            (Some(from_map), Some(to_map)) if from_map != to_map => {
                Err(EditError::ChannelMismatch {
                    from: Box::new(*from_map),
                    to: Box::new(*to_map),
                })
            }
            _ => Ok(()),
        }
    }

    /// Refuses the event wire `wire`, from `from` to `to`, if the sum at `to` would hold more than
    /// [`EventCapacity::MAX`] events with it.
    fn check_event_sum_capacity(
        &self,
        wire: Wire,
        from: Port<EventOutput>,
        to: Port<EventInput>,
    ) -> Result<(), EditError> {
        let mut total_events = self.event_output_capacity(from);
        for source in self.index.event_sources(to) {
            total_events = total_events.saturating_add(self.event_output_capacity(source));
        }
        if total_events > EventCapacity::MAX.get() {
            return Err(EditError::EventSumCapacity {
                wire,
                port: to,
                total_events,
            });
        }
        Ok(())
    }

    /// The capacity of the event output port `port`, or 0 if it does not exist.
    fn event_output_capacity(&self, port: Port<EventOutput>) -> usize {
        self.declaration(port.node)
            .and_then(|declaration| declaration.event_outputs().get(port.index))
            .map_or(0, |capacity| capacity.get())
    }

    /// Refuses `wire`, from `source_node` to `target_node`, if it would make an arrival past
    /// [`MAX_LATENCY`].
    fn check_path_latency(
        &self,
        wire: Wire,
        source_node: NodeKey,
        target_node: NodeKey,
    ) -> Result<(), EditError> {
        let arrival_at_source = self.index.arrival(source_node, &self.nodes);
        let latency_of_source = latency_frames(&self.nodes, source_node);
        let reach_of_target = self.index.reach(target_node, &self.nodes);
        let arrival = arrival_at_source
            .saturating_add(latency_of_source)
            .saturating_add(reach_of_target);
        if arrival > MAX_LATENCY.samples().get() {
            return Err(EditError::PathLatency {
                wire,
                arrival: Arrival::new(Samples::new(arrival)),
            });
        }
        Ok(())
    }

    /// Stores the new wire `wire`.
    fn add_wire(&mut self, wire: Wire) {
        self.index.add_wire(wire);
        self.wires.insert(wire);
    }

    /// Drops `wire`, and reports whether it was there.
    fn remove_wire(&mut self, wire: Wire) -> bool {
        let was_there = self.wires.remove(&wire);
        if was_there {
            self.index.remove_wire(wire);
        }
        was_there
    }
}

/// The frames of the latency `node` states: an output states none.
fn latency_frames(nodes: &BTreeMap<NodeKey, Declaration>, node: NodeKey) -> usize {
    nodes
        .get(&node)
        .map_or(0, |declaration| declaration.latency().samples().get())
}

/// The error for a port index past the node's ports of `port_kind`.
fn unknown_port<P: PortIndex>(
    node: NodeKey,
    port_kind: PortKind,
    index: P,
    port_count: usize,
) -> EditError {
    EditError::UnknownPort {
        node,
        port_kind,
        position: index.position(),
        port_count,
    }
}

/// The declaration of an output of `map`: one audio input port.
fn output_declaration(map: ChannelMap) -> Declaration {
    Declaration::new(Latency::ZERO)
        .audio_input(map)
        .build()
        .expect("one port is within MAX_PORTS_PER_KIND")
}

/// The one audio input port of the declaration of an output.
fn only_audio_input(declaration: &Declaration) -> AudioInput {
    let [input] = declaration
        .audio_inputs()
        .indices()
        .expect("the declaration of an output has one audio input port");
    input
}
