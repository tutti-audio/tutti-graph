//! The `Spec`: the structure of a graph, valid by construction.

use crate::key::{AnyWire, AudioWire, EventWire, NodeKey, Port};
use std::collections::{BTreeMap, BTreeSet};
use tutti_buffers::ChannelMap;
use tutti_graph_node::{
    Arrival, AudioInput, AudioOutput, Declaration, EventCapacity, EventInput, EventOutput,
    PortIndex, PortKind,
};
use tutti_units::{Latency, Samples};

/// The latency budget: 10 s at 192 kHz, the highest rate the units name
/// ([`SampleRate::HZ_192000`](tutti_units::SampleRate::HZ_192000)), which is 1 920 000 frames.
///
/// One figure bounds both what a node states and what a path adds up to, so it is named for the
/// quantity it bounds, as `MAX_PORTS` is. [`Spec::add`] refuses a node that states more with
/// [`EditError::Latency`]. The arrival `a(n)` of every node and output (the largest latency summed
/// over the paths into it, which does not include the node's own latency) is at most this, and
/// [`Spec::connect`] refuses a wire that would break that with [`EditError::PathLatency`]. A delay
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

/// A port named by a call: the node, the kind of port and its position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortRef {
    /// The node the port belongs to.
    pub key: NodeKey,
    /// The kind of the port.
    pub kind: PortKind,
    /// The position the call named.
    pub position: usize,
}

/// The two channel maps of a wire that cannot join. A channel map is large, so
/// [`EditError::ChannelMismatch`] boxes this.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a wire cannot join the channel map {from:?} to the channel map {to:?}")]
pub struct MapMismatch {
    /// The map of the output port.
    pub from: ChannelMap,
    /// The map of the input port.
    pub to: ChannelMap,
}

/// Why an edit of a [`Spec`] was refused. A refused edit leaves the `Spec` unchanged.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EditError {
    /// The key is already a node or an output of the `Spec`.
    #[error("the key {0} is already in the graph")]
    DuplicateKey(NodeKey),
    /// The call names a node or output that is not in the `Spec`.
    #[error("no node or output has the key {0}")]
    NoSuchNode(NodeKey),
    /// The call names a port past the node's ports of that kind.
    #[error(
        "the node {} has no {} port at position {}: it has {count}",
        .port.key, .port.kind, .port.position
    )]
    NoSuchPort {
        /// The port the call named.
        port: PortRef,
        /// How many ports of that kind the node has.
        count: usize,
    },
    /// The two ports of a wire have different channel maps.
    #[error(transparent)]
    ChannelMismatch(Box<MapMismatch>),
    /// The wire is already in the `Spec`.
    #[error("the wire {0} is already in the graph")]
    DuplicateWire(AnyWire),
    /// The wire would close a cycle.
    #[error("the wire {0} would close a cycle")]
    Cycle(AnyWire),
    /// The wire would make the join at its event input port hold more events than a
    /// [`EventCapacity`] can.
    #[error(
        "the wire {wire} would make the join at {} port {} of node {} hold {events} events, \
         at most {} fit",
        .port.kind, .port.position, .port.key, EventCapacity::MAX.get()
    )]
    JoinCapacity {
        /// The wire that was refused.
        wire: AnyWire,
        /// The event input port the wires join at.
        port: PortRef,
        /// The events the join would hold: the sum of the capacities of its sources.
        events: usize,
    },
    /// The latency a node states is past [`MAX_LATENCY`].
    #[error(
        "the node {node} states a latency of {} frames, past the budget of {} frames",
        .latency.samples().get(), MAX_LATENCY.samples().get()
    )]
    Latency {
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
        wire: AnyWire,
        /// The largest arrival the wire would cause downstream of it.
        arrival: Arrival,
    },
}

/// The structure of a graph: the nodes with their declarations, the outputs with their channel
/// maps and the audio and event wires.
///
/// Its fields are private and only its edits change it, so every `Spec` is valid: every wire joins
/// two existing ports of equal channel maps, every key is unique and the wires form no cycle. An
/// edit that fails changes nothing. A `Spec` holds structure only: no gain, range, fade, mode, mix,
/// smoothing or delay.
///
/// An *output* is the boundary of the graph: a key with one audio input port of a channel map, no
/// output port and no latency. It is reached by ordinary audio wires and its value is read after a
/// render. Nodes and outputs share one key space.
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::Declaration;
/// use tutti_graph_spec::{AudioWire, NodeKey, Port, Spec};
/// use tutti_units::Latency;
///
/// let mut spec = Spec::new();
/// let source = Declaration::new(Latency::ZERO).audio_output(ChannelMap::STEREO).build()?;
/// let [from] = source.audio_outputs().indices()?;
/// spec.add(NodeKey::new(1), source)?;
/// let to = spec.add_output(NodeKey::new(2), ChannelMap::STEREO)?;
/// spec.connect(AudioWire::new(Port::new(NodeKey::new(1), from), to))?;
/// assert_eq!(spec.audio_wires().count(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spec {
    nodes: BTreeMap<NodeKey, Declaration>,
    /// The declaration of an output: one audio input of its map.
    outputs: BTreeMap<NodeKey, Declaration>,
    wires: Wires,
    /// What is derived from `wires`: updated with it, in one place.
    adjacency: Adjacency,
}

/// The wires of a `Spec`, one set for each kind.
#[derive(Clone, Debug, Default, PartialEq)]
struct Wires {
    audio: BTreeSet<AudioWire>,
    event: BTreeSet<EventWire>,
}

impl Wires {
    fn contains(&self, wire: AnyWire) -> bool {
        match wire {
            AnyWire::Audio(wire) => self.audio.contains(&wire),
            AnyWire::Event(wire) => self.event.contains(&wire),
        }
    }

    /// Adds `wire` and reports whether it was new.
    fn insert(&mut self, wire: AnyWire) -> bool {
        match wire {
            AnyWire::Audio(wire) => self.audio.insert(wire),
            AnyWire::Event(wire) => self.event.insert(wire),
        }
    }

    /// Drops `wire` and reports whether it was there.
    fn remove(&mut self, wire: AnyWire) -> bool {
        match wire {
            AnyWire::Audio(wire) => self.audio.remove(&wire),
            AnyWire::Event(wire) => self.event.remove(&wire),
        }
    }
}

/// For each node, the nodes at the other end of its wires, with the number of wires to each.
type Links = BTreeMap<NodeKey, BTreeMap<NodeKey, usize>>;

/// What is derived from the wires of a `Spec`, so that a search does not scan them: the wires
/// grouped by the port they lead into, and the graph of nodes the cycle and latency searches walk.
///
/// [`insert`](Self::insert) and [`remove`](Self::remove) are the only updates, so the indexes are a
/// function of the wires they were given.
#[derive(Clone, Debug, Default, PartialEq)]
struct Adjacency {
    /// For each audio input port, the output ports wired to it, grouped by target.
    audio_into: BTreeMap<Port<AudioInput>, BTreeSet<Port<AudioOutput>>>,
    /// The same for the event wires.
    event_into: BTreeMap<Port<EventInput>, BTreeSet<Port<EventOutput>>>,
    /// For each node, the nodes its wires lead to, with the number of wires to each.
    successors: Links,
    /// The same wires from the other end: for each node, the nodes with a wire to it, and how many.
    predecessors: Links,
}

impl Adjacency {
    /// Records the new wire `wire` in every index.
    fn insert(&mut self, wire: AnyWire) {
        let (from, to) = match wire {
            AnyWire::Audio(w) => {
                self.audio_into.entry(w.to).or_default().insert(w.from);
                (w.from.key, w.to.key)
            }
            AnyWire::Event(w) => {
                self.event_into.entry(w.to).or_default().insert(w.from);
                (w.from.key, w.to.key)
            }
        };
        *self
            .successors
            .entry(from)
            .or_default()
            .entry(to)
            .or_default() += 1;
        *self
            .predecessors
            .entry(to)
            .or_default()
            .entry(from)
            .or_default() += 1;
    }

    /// Drops the wire `wire`, which was recorded, from every index.
    fn remove(&mut self, wire: AnyWire) {
        let (from, to) = match wire {
            AnyWire::Audio(w) => {
                if let Some(sources) = self.audio_into.get_mut(&w.to) {
                    sources.remove(&w.from);
                    if sources.is_empty() {
                        self.audio_into.remove(&w.to);
                    }
                }
                (w.from.key, w.to.key)
            }
            AnyWire::Event(w) => {
                if let Some(sources) = self.event_into.get_mut(&w.to) {
                    sources.remove(&w.from);
                    if sources.is_empty() {
                        self.event_into.remove(&w.to);
                    }
                }
                (w.from.key, w.to.key)
            }
        };
        drop_link(&mut self.successors, from, to);
        drop_link(&mut self.predecessors, to, from);
    }

    /// The output ports wired to the audio input `port`, in order.
    fn audio_into(&self, port: Port<AudioInput>) -> impl Iterator<Item = Port<AudioOutput>> {
        self.audio_into.get(&port).into_iter().flatten().copied()
    }

    /// The output ports wired to the event input `port`, in order.
    fn event_into(&self, port: Port<EventInput>) -> impl Iterator<Item = Port<EventOutput>> {
        self.event_into.get(&port).into_iter().flatten().copied()
    }
}

impl Spec {
    /// An empty `Spec`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            nodes: BTreeMap::new(),
            outputs: BTreeMap::new(),
            wires: Wires::default(),
            adjacency: Adjacency::default(),
        }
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
        self.wires.audio.iter().copied()
    }

    /// The event wires, ordered by `(from, to)`.
    pub fn event_wires(&self) -> impl Iterator<Item = EventWire> {
        self.wires.event.iter().copied()
    }

    /// The audio wires into the input port `port`, in the order a join sums them: by source port,
    /// that is by key and then by index. A port that does not exist or has no wire gives none.
    pub fn audio_wires_into(&self, port: Port<AudioInput>) -> impl Iterator<Item = AudioWire> {
        self.adjacency
            .audio_into(port)
            .map(move |from| AudioWire::new(from, port))
    }

    /// The event wires into the input port `port`, in the order a join merges them: by source port,
    /// that is by key and then by index. A port that does not exist or has no wire gives none.
    pub fn event_wires_into(&self, port: Port<EventInput>) -> impl Iterator<Item = EventWire> {
        self.adjacency
            .event_into(port)
            .map(move |from| EventWire::new(from, port))
    }

    /// The keys of the nodes and of the outputs together, in key order: the order of the node
    /// index, with the outputs among it.
    pub fn keys(&self) -> impl Iterator<Item = NodeKey> {
        Keys {
            nodes: self.nodes.keys().copied().peekable(),
            outputs: self.outputs.keys().copied().peekable(),
        }
    }

    /// Whether the `Spec` holds `wire`.
    #[must_use]
    pub fn contains_wire(&self, wire: impl Into<AnyWire>) -> bool {
        self.wires.contains(wire.into())
    }

    /// Adds the node `key` with the declaration its `prepare` returned.
    ///
    /// # Errors
    ///
    /// [`EditError::DuplicateKey`] when `key` is a node or an output, and
    /// [`EditError::Latency`] when the stated latency is past [`MAX_LATENCY`]. The key is
    /// checked first. The `Spec` is unchanged on an error.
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
    /// [`EditError::DuplicateKey`] when `key` is a node or an output. The `Spec` is unchanged on an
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
        let touches = |from: NodeKey, to: NodeKey| from == key || to == key;
        let audio: Vec<AudioWire> = self
            .wires
            .audio
            .iter()
            .copied()
            .filter(|w| touches(w.from.key, w.to.key))
            .collect();
        let event: Vec<EventWire> = self
            .wires
            .event
            .iter()
            .copied()
            .filter(|w| touches(w.from.key, w.to.key))
            .collect();
        for wire in audio {
            self.take(wire.into());
        }
        for wire in event {
            self.take(wire.into());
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
    /// [`EditError::PathLatency`]. The `Spec` is unchanged on an error.
    pub fn connect(&mut self, wire: impl Into<AnyWire>) -> Result<(), EditError> {
        let wire = wire.into();
        if let Some((from, to)) = self.ports_of(wire)?
            && from != to
        {
            return Err(EditError::ChannelMismatch(Box::new(MapMismatch {
                from: *from,
                to: *to,
            })));
        }
        if self.contains_wire(wire) {
            return Err(EditError::DuplicateWire(wire));
        }
        let (from, to) = match wire {
            AnyWire::Audio(w) => (w.from.key, w.to.key),
            AnyWire::Event(w) => (w.from.key, w.to.key),
        };
        if self.reaches(to, from) {
            return Err(EditError::Cycle(wire));
        }
        if let AnyWire::Event(w) = wire {
            self.check_join(w)?;
        }
        self.check_arrival(wire, from, to)?;
        self.put(wire);
        Ok(())
    }

    /// Removes `wire` and reports whether it was there: `Ok(false)` is a wire that this `Spec` does
    /// not hold between two ports that exist.
    ///
    /// # Errors
    ///
    /// [`EditError::NoSuchNode`] when either end names a node or output that is not in the `Spec`,
    /// and [`EditError::NoSuchPort`] when a port is past the node's ports of its kind (the output
    /// port first). The `Spec` is unchanged on an error.
    #[must_use = "a refused disconnect is an error, and `false` says the wire was not there"]
    pub fn disconnect(&mut self, wire: impl Into<AnyWire>) -> Result<bool, EditError> {
        let wire = wire.into();
        self.ports_of(wire)?;
        Ok(self.take(wire))
    }

    /// The channel maps of the ports `wire` names, for an audio wire, or `None` for an event wire:
    /// both nodes exist and both ports exist, the output port checked first.
    fn ports_of(&self, wire: AnyWire) -> Result<Option<(&ChannelMap, &ChannelMap)>, EditError> {
        let (from, to) = match wire {
            AnyWire::Audio(w) => (w.from.key, w.to.key),
            AnyWire::Event(w) => (w.from.key, w.to.key),
        };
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
            .wires
            .event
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
            .arrival(from)
            .saturating_add(self.latency_of(from))
            .saturating_add(self.reach(to));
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

    /// The arrival `a(node)`: the largest, over the wires into `node`, of the arrival of the
    /// wire's source plus its latency, or 0 with no wire in. Each node upstream is visited once.
    fn arrival(&self, node: NodeKey) -> usize {
        self.longest(node, &self.adjacency.predecessors, true)
    }

    /// The largest sum of the latencies of the nodes along a path from `node`, the path's last
    /// node left out, or 0 for a node with no wire out. Each node downstream is visited once.
    fn reach(&self, node: NodeKey) -> usize {
        self.longest(node, &self.adjacency.successors, false)
    }

    /// The largest sum of latencies along a path from `node` over `links`, the path's last node
    /// left out. A step from a node to the next adds the latency of the next node when `of_next`
    /// (a walk backwards: the arrival of a node is that of its source plus the source's latency)
    /// and of the node it leaves otherwise. A postorder walk, each node visited once.
    fn longest(&self, node: NodeKey, links: &Links, of_next: bool) -> usize {
        let mut best: BTreeMap<NodeKey, usize> = BTreeMap::new();
        let mut stack = vec![(node, false)];
        while let Some((key, expanded)) = stack.pop() {
            if best.contains_key(&key) {
                continue;
            }
            let next = links.get(&key).into_iter().flat_map(BTreeMap::keys);
            if expanded {
                let longest = next
                    .map(|&n| {
                        best[&n].saturating_add(self.latency_of(if of_next { n } else { key }))
                    })
                    .max()
                    .unwrap_or(0);
                best.insert(key, longest);
            } else {
                stack.push((key, true));
                stack.extend(next.filter(|n| !best.contains_key(*n)).map(|&n| (n, false)));
            }
        }
        best[&node]
    }

    /// Whether `target` is `start` or can be reached from it along wires: a depth-first search,
    /// each node visited once.
    fn reaches(&self, start: NodeKey, target: NodeKey) -> bool {
        let mut seen = BTreeSet::from([start]);
        let mut stack = vec![start];
        while let Some(node) = stack.pop() {
            if node == target {
                return true;
            }
            for &next in self
                .adjacency
                .successors
                .get(&node)
                .into_iter()
                .flat_map(BTreeMap::keys)
            {
                if seen.insert(next) {
                    stack.push(next);
                }
            }
        }
        false
    }

    /// Stores the new wire `wire`.
    fn put(&mut self, wire: AnyWire) {
        self.wires.insert(wire);
        self.adjacency.insert(wire);
    }

    /// Drops `wire`, and reports whether it was there.
    fn take(&mut self, wire: AnyWire) -> bool {
        let removed = self.wires.remove(wire);
        if removed {
            self.adjacency.remove(wire);
        }
        removed
    }
}

/// Drops one wire between `node` and `other` from `links`.
fn drop_link(links: &mut Links, node: NodeKey, other: NodeKey) {
    let Some(ends) = links.get_mut(&node) else {
        return;
    };
    if let Some(count) = ends.get_mut(&other) {
        *count -= 1;
        if *count == 0 {
            ends.remove(&other);
        }
    }
    if ends.is_empty() {
        links.remove(&node);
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
