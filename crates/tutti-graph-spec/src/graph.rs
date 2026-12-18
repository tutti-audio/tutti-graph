//! The `Graph`: the structure of a graph, valid by construction.

mod error;
mod index;

use crate::kind::{Audio, Event};
use crate::wire::{AnyWire, AudioWire, EventWire, NodeKey, Port};
use index::{Adjacency, Wires};
use std::collections::BTreeMap;
use tutti_buffers::ChannelMap;
use tutti_graph_node::{
    Arrival, AudioInput, Declaration, EventCapacity, EventInput, PortIndex, PortKind,
};
use tutti_units::{Latency, Samples};

pub use error::{EditError, PortRef};

/// The latency budget: 10 s at 192 kHz, the highest rate the units name
/// ([`SampleRate::HZ_192000`](tutti_units::SampleRate::HZ_192000)), which is 1 920 000 frames.
///
/// One figure bounds both what a node states and what a path adds up to, so it is named for the
/// quantity it bounds, as `MAX_PORTS` is. [`Graph::add`] refuses a node that states more with
/// [`EditError::Latency`]. The arrival `a(n)` of every node and output (the largest latency summed
/// over the paths into it, which does not include the node's own latency) is at most this, and
/// [`Graph::connect`] refuses a wire that would break that with [`EditError::PathLatency`]. A delay
/// is the difference of two arrivals or an arrival less one, so no delay in a plan is longer; the
/// verifier checks that too ([`VerifyError::DelayTooLong`](crate::VerifyError::DelayTooLong)).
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
/// use tutti_graph_spec::{AudioWire, NodeKey, Port, Graph};
/// use tutti_units::Latency;
///
/// let mut graph = Graph::new();
/// let source = Declaration::new(Latency::ZERO).audio_output(ChannelMap::STEREO).build()?;
/// let [from] = source.audio_outputs().indices()?;
/// graph.add(NodeKey::new(1), source)?;
/// let to = graph.add_output(NodeKey::new(2), ChannelMap::STEREO)?;
/// graph.connect(AudioWire::new(Port::new(NodeKey::new(1), from), to))?;
/// assert_eq!(graph.audio_wires().count(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    nodes: BTreeMap<NodeKey, Declaration>,
    /// The declaration of an output: one audio input of its map.
    outputs: BTreeMap<NodeKey, Declaration>,
    audio: Wires<Audio>,
    events: Wires<Event>,
    /// What is derived from the wires: updated with them, in `put` and `take`.
    adjacency: Adjacency,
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

    /// The declaration of the node or output `key`.
    #[must_use]
    pub fn declaration(&self, key: NodeKey) -> Option<&Declaration> {
        self.nodes.get(&key).or_else(|| self.outputs.get(&key))
    }

    /// Whether `key` is an output.
    #[must_use]
    pub fn is_output(&self, key: NodeKey) -> bool {
        self.outputs.contains_key(&key)
    }

    /// The audio wires, ordered by `(from, to)`.
    pub fn audio_wires(&self) -> impl Iterator<Item = AudioWire> {
        self.audio.set.iter().copied()
    }

    /// The event wires, ordered by `(from, to)`.
    pub fn event_wires(&self) -> impl Iterator<Item = EventWire> {
        self.events.set.iter().copied()
    }

    /// The audio wires into the input port `port`, in the order a join sums them: by source port,
    /// that is by key and then by index. A port that does not exist or has no wire gives none.
    pub fn audio_wires_into(&self, port: Port<AudioInput>) -> impl Iterator<Item = AudioWire> {
        self.audio.wires_into(port)
    }

    /// The event wires into the input port `port`, in the order a join merges them: by source port,
    /// that is by key and then by index. A port that does not exist or has no wire gives none.
    pub fn event_wires_into(&self, port: Port<EventInput>) -> impl Iterator<Item = EventWire> {
        self.events.wires_into(port)
    }

    /// The keys of the nodes and of the outputs together, in key order: the order of the node
    /// index, with the outputs among it.
    pub fn keys(&self) -> impl Iterator<Item = NodeKey> {
        Keys {
            nodes: self.nodes.keys().copied().peekable(),
            outputs: self.outputs.keys().copied().peekable(),
        }
    }

    /// Whether the `Graph` holds `wire`.
    #[must_use]
    pub fn contains_wire(&self, wire: impl Into<AnyWire>) -> bool {
        match wire.into() {
            AnyWire::Audio(wire) => self.audio.set.contains(&wire),
            AnyWire::Event(wire) => self.events.set.contains(&wire),
        }
    }

    /// Adds the node `key` with the declaration its `prepare` returned.
    ///
    /// # Errors
    ///
    /// [`EditError::DuplicateKey`] when `key` is a node or an output, and
    /// [`EditError::Latency`] when the stated latency is past [`MAX_LATENCY`]. The key is
    /// checked first. The `Graph` is unchanged on an error.
    pub fn add(&mut self, key: NodeKey, declaration: Declaration) -> Result<(), EditError> {
        if self.declaration(key).is_some() {
            return Err(EditError::DuplicateKey(key));
        }
        let latency = declaration.latency();
        if latency > MAX_LATENCY {
            return Err(EditError::Latency { node: key, latency });
        }
        self.nodes.insert(key, declaration);
        Ok(())
    }

    /// Adds the output `key` of channel map `map` and returns its input port.
    ///
    /// # Errors
    ///
    /// [`EditError::DuplicateKey`] when `key` is a node or an output. The `Graph` is unchanged on an
    /// error.
    pub fn add_output(
        &mut self,
        key: NodeKey,
        map: ChannelMap,
    ) -> Result<Port<AudioInput>, EditError> {
        if self.declaration(key).is_some() {
            return Err(EditError::DuplicateKey(key));
        }
        let (declaration, input) = output_declaration(map);
        self.outputs.insert(key, declaration);
        Ok(Port::new(key, input))
    }

    /// Removes the node or output `key` and every wire that touches it.
    ///
    /// # Errors
    ///
    /// [`EditError::NoSuchNode`] when `key` is neither.
    pub fn remove(&mut self, key: NodeKey) -> Result<(), EditError> {
        if self.nodes.remove(&key).is_none() && self.outputs.remove(&key).is_none() {
            return Err(EditError::NoSuchNode(key));
        }
        let audio = self.audio.touching(key);
        let events = self.events.touching(key);
        for wire in audio.into_iter().map(AnyWire::from) {
            self.take(wire);
        }
        for wire in events.into_iter().map(AnyWire::from) {
            self.take(wire);
        }
        Ok(())
    }

    /// Adds `wire`.
    ///
    /// The checks run in this order, and the first that fails is the error: both nodes exist, both
    /// ports exist (the output port first), an audio wire joins equal channel maps, the wire is new,
    /// it closes no cycle, an event wire leaves the join at its input port within
    /// [`EventCapacity::MAX`], and no arrival downstream of the wire passes [`MAX_LATENCY`]. The cycle
    /// test is a search from the wire's target node for its source node over the wires, in time
    /// linear in the nodes and wires. An event wire closes a cycle with audio wires too.
    ///
    /// The latency test adds the largest arrival into the wire's source node and that node's own
    /// latency to the largest sum of latencies along a path leaving the target node. Every arrival
    /// before the edit is within the budget, so this sum alone says whether the edit keeps them so.
    /// It walks the nodes upstream of the source and downstream of the target, each once, and no
    /// other: O(V' + E') over those nodes and the wires between them, never the whole graph, and
    /// nothing is stored between edits.
    ///
    /// # Errors
    ///
    /// [`EditError::NoSuchNode`], [`EditError::NoSuchPort`], [`EditError::ChannelMismatch`],
    /// [`EditError::DuplicateWire`], [`EditError::Cycle`], [`EditError::JoinCapacity`] or
    /// [`EditError::PathLatency`]. The `Graph` is unchanged on an error.
    pub fn connect(&mut self, wire: impl Into<AnyWire>) -> Result<(), EditError> {
        let wire = wire.into();
        if let Some((from, to)) = self.ports_of(wire)?
            && from != to
        {
            return Err(EditError::ChannelMismatch {
                from: Box::new(*from),
                to: Box::new(*to),
            });
        }
        if self.contains_wire(wire) {
            return Err(EditError::DuplicateWire(wire));
        }
        let (from, to) = wire.keys();
        if self.adjacency.reaches(to, from) {
            return Err(EditError::Cycle(wire));
        }
        if let AnyWire::Event(w) = wire {
            self.check_join(w)?;
        }
        self.check_arrival(wire, from, to)?;
        self.put(wire);
        Ok(())
    }

    /// Removes `wire` and reports whether it was there: `Ok(false)` is a wire that this `Graph` does
    /// not hold between two ports that exist.
    ///
    /// # Errors
    ///
    /// [`EditError::NoSuchNode`] when either end names a node or output that is not in the `Graph`,
    /// and [`EditError::NoSuchPort`] when a port is past the node's ports of its kind (the output
    /// port first). The `Graph` is unchanged on an error.
    #[must_use = "a refused disconnect is an error, and `false` says the wire was not there"]
    pub fn disconnect(&mut self, wire: impl Into<AnyWire>) -> Result<bool, EditError> {
        let wire = wire.into();
        self.ports_of(wire)?;
        Ok(self.take(wire))
    }

    /// The channel maps of the ports `wire` names, for an audio wire, or `None` for an event wire:
    /// both nodes exist and both ports exist, the output port checked first.
    fn ports_of(&self, wire: AnyWire) -> Result<Option<(&ChannelMap, &ChannelMap)>, EditError> {
        let (from, to) = wire.keys();
        let from_declaration = self.declaration(from).ok_or(EditError::NoSuchNode(from))?;
        let to_declaration = self.declaration(to).ok_or(EditError::NoSuchNode(to))?;
        match wire {
            AnyWire::Audio(w) => {
                let out = from_declaration.audio_outputs();
                let input = to_declaration.audio_inputs();
                let from_map = out.get(w.from.index).ok_or_else(|| {
                    no_port(w.from.key, PortKind::AudioOutput, w.from.index, out.len())
                })?;
                let to_map = input.get(w.to.index).ok_or_else(|| {
                    no_port(w.to.key, PortKind::AudioInput, w.to.index, input.len())
                })?;
                Ok(Some((from_map, to_map)))
            }
            AnyWire::Event(w) => {
                let out = from_declaration.event_outputs();
                let input = to_declaration.event_inputs();
                if out.get(w.from.index).is_none() {
                    return Err(no_port(
                        w.from.key,
                        PortKind::EventOutput,
                        w.from.index,
                        out.len(),
                    ));
                }
                if input.get(w.to.index).is_none() {
                    return Err(no_port(
                        w.to.key,
                        PortKind::EventInput,
                        w.to.index,
                        input.len(),
                    ));
                }
                Ok(None)
            }
        }
    }

    /// Refuses the event wire `wire` if the join at its input port would hold more than
    /// [`EventCapacity::MAX`] events with it.
    fn check_join(&self, wire: EventWire) -> Result<(), EditError> {
        let capacity = |w: &EventWire| {
            self.declaration(w.from.key)
                .and_then(|d| d.event_outputs().get(w.from.index))
                .map_or(0, |c| c.get())
        };
        let events = self
            .events
            .set
            .iter()
            .filter(|w| w.to == wire.to)
            .map(capacity)
            .fold(capacity(&wire), usize::saturating_add);
        if events > EventCapacity::MAX.get() {
            return Err(EditError::JoinCapacity {
                wire: wire.into(),
                port: PortRef {
                    key: wire.to.key,
                    kind: PortKind::EventInput,
                    position: wire.to.index.position(),
                },
                events,
            });
        }
        Ok(())
    }

    /// Refuses `wire`, from `from` to `to`, if it would make an arrival past [`MAX_LATENCY`].
    fn check_arrival(&self, wire: AnyWire, from: NodeKey, to: NodeKey) -> Result<(), EditError> {
        let arrival = self
            .adjacency
            .arrival(from, |k| self.latency_of(k))
            .saturating_add(self.latency_of(from))
            .saturating_add(self.adjacency.reach(to, |k| self.latency_of(k)));
        if arrival > MAX_LATENCY.samples().get() {
            return Err(EditError::PathLatency {
                wire,
                arrival: Arrival::new(Samples::new(arrival)),
            });
        }
        Ok(())
    }

    /// The frames of the latency `key` states: an output states none.
    fn latency_of(&self, key: NodeKey) -> usize {
        self.nodes
            .get(&key)
            .map_or(0, |d| d.latency().samples().get())
    }

    /// Stores the new wire `wire`.
    fn put(&mut self, wire: AnyWire) {
        self.adjacency.insert(wire);
        match wire {
            AnyWire::Audio(w) => self.audio.insert(w),
            AnyWire::Event(w) => self.events.insert(w),
        };
    }

    /// Drops `wire`, and reports whether it was there.
    fn take(&mut self, wire: AnyWire) -> bool {
        let removed = match wire {
            AnyWire::Audio(w) => self.audio.remove(w),
            AnyWire::Event(w) => self.events.remove(w),
        };
        if removed {
            self.adjacency.remove(wire);
        }
        removed
    }
}

/// The merge of the node keys and the output keys, which never share a key.
struct Keys<N: Iterator<Item = NodeKey>, O: Iterator<Item = NodeKey>> {
    nodes: core::iter::Peekable<N>,
    outputs: core::iter::Peekable<O>,
}

impl<N: Iterator<Item = NodeKey>, O: Iterator<Item = NodeKey>> Iterator for Keys<N, O> {
    type Item = NodeKey;

    fn next(&mut self) -> Option<NodeKey> {
        match (self.nodes.peek(), self.outputs.peek()) {
            (Some(node), Some(output)) if output < node => self.outputs.next(),
            (Some(_), _) => self.nodes.next(),
            (None, _) => self.outputs.next(),
        }
    }
}

/// The error for a port index past the node's ports of `kind`.
fn no_port<P: PortIndex>(key: NodeKey, kind: PortKind, index: P, count: usize) -> EditError {
    EditError::NoSuchPort {
        port: PortRef {
            key,
            kind,
            position: index.position(),
        },
        count,
    }
}

/// The declaration of an output of `map` and the index of its one input port.
fn output_declaration(map: ChannelMap) -> (Declaration, AudioInput) {
    let declaration = Declaration::new(Latency::ZERO)
        .audio_input(map)
        .build()
        .expect("one port is within MAX_PORTS");
    let [input] = declaration
        .audio_inputs()
        .indices()
        .expect("the declaration has one audio input");
    (declaration, input)
}
