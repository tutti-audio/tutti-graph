//! What a [`Graph`](crate::Graph) derives from its wires: the sources of each input port and the
//! node-to-node links its cycle and latency searches walk.

use crate::wire::{NodeKey, Port, Wire};
use std::collections::{BTreeMap, BTreeSet};
use tutti_graph_node::{AudioInput, AudioOutput, EventInput, EventOutput};

/// For each node, the nodes at the other end of its wires, with the number of wires to each.
type Links = BTreeMap<NodeKey, BTreeMap<NodeKey, usize>>;

/// What a [`Graph`](crate::Graph) derives from its wires: the sources of each input port, in
/// source order, and the node-to-node links its cycle and latency searches walk.
///
/// [`insert`](Self::insert) and [`remove`](Self::remove) are the only updates, so every map is a
/// function of the wires it was given.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct GraphIndex {
    /// For each audio input port, the audio output ports wired to it.
    audio: BTreeMap<Port<AudioInput>, BTreeSet<Port<AudioOutput>>>,
    /// For each event input port, the event output ports wired to it.
    events: BTreeMap<Port<EventInput>, BTreeSet<Port<EventOutput>>>,
    /// For each node, the nodes its wires lead to, with the number of wires to each.
    successors: Links,
    /// The same wires from the other end: for each node, the nodes with a wire to it, and how many.
    predecessors: Links,
}

impl GraphIndex {
    /// Records the new wire `wire`.
    pub(super) fn insert(&mut self, wire: Wire) {
        match wire {
            Wire::Audio { from, to } => self.audio.entry(to).or_default().insert(from),
            Wire::Event { from, to } => self.events.entry(to).or_default().insert(from),
        };
        let (from, to) = wire.endpoints();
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

    /// Drops the wire `wire`, which was recorded.
    pub(super) fn remove(&mut self, wire: Wire) {
        match wire {
            Wire::Audio { from, to } => drop_source(&mut self.audio, to, from),
            Wire::Event { from, to } => drop_source(&mut self.events, to, from),
        }
        let (from, to) = wire.endpoints();
        drop_link(&mut self.successors, from, to);
        drop_link(&mut self.predecessors, to, from);
    }

    /// The output ports wired to the audio input `port`, in source order.
    pub(super) fn audio_sources(
        &self,
        port: Port<AudioInput>,
    ) -> impl Iterator<Item = Port<AudioOutput>> {
        self.audio.get(&port).into_iter().flatten().copied()
    }

    /// The output ports wired to the event input `port`, in source order.
    pub(super) fn event_sources(
        &self,
        port: Port<EventInput>,
    ) -> impl Iterator<Item = Port<EventOutput>> {
        self.events.get(&port).into_iter().flatten().copied()
    }

    /// The arrival `a(node)`: the largest, over the wires into `node`, of the arrival of the
    /// wire's source plus its latency, or 0 with no wire in. Each node upstream is visited once.
    /// `latency` is the frames of the latency a node states.
    pub(super) fn arrival(&self, node: NodeKey, latency: impl Fn(NodeKey) -> usize) -> usize {
        longest(
            &mut BTreeMap::new(),
            node,
            &self.predecessors,
            true,
            latency,
        )
    }

    /// The arrival of each of `nodes`, and of every node upstream of them, in one postorder pass:
    /// the walks of all the nodes share one table, so each node is visited once in all.
    pub(super) fn arrivals(
        &self,
        nodes: impl IntoIterator<Item = NodeKey>,
        latency: impl Fn(NodeKey) -> usize,
    ) -> BTreeMap<NodeKey, usize> {
        let mut best = BTreeMap::new();
        for node in nodes {
            longest(&mut best, node, &self.predecessors, true, &latency);
        }
        best
    }

    /// The largest sum of the latencies of the nodes along a path from `node`, the path's last
    /// node left out, or 0 for a node with no wire out. Each node downstream is visited once.
    pub(super) fn reach(&self, node: NodeKey, latency: impl Fn(NodeKey) -> usize) -> usize {
        longest(&mut BTreeMap::new(), node, &self.successors, false, latency)
    }

    /// Whether `target` is `start` or can be reached from it along wires: a depth-first search,
    /// each node visited once.
    pub(super) fn reaches(&self, start: NodeKey, target: NodeKey) -> bool {
        let mut seen = BTreeSet::from([start]);
        let mut stack = vec![start];
        while let Some(node) = stack.pop() {
            if node == target {
                return true;
            }
            for &next in self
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
}

/// Drops `from` from the sources of `port`, and the entry once it has none.
fn drop_source<I: Ord, O: Ord>(
    sources: &mut BTreeMap<Port<I>, BTreeSet<Port<O>>>,
    port: Port<I>,
    from: Port<O>,
) {
    if let Some(ports) = sources.get_mut(&port) {
        ports.remove(&from);
        if ports.is_empty() {
            sources.remove(&port);
        }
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

/// The largest sum of latencies along a path from `node` over `links`, the path's last node
/// left out. A step from a node to the next adds the latency of the next node when `of_next`
/// (a walk backwards: the arrival of a node is that of its source plus the source's latency)
/// and of the node it leaves otherwise. A postorder walk, each node visited once: `best` holds
/// the result of every node walked so far and is shared by the walks that pass it, so a node
/// walked once is never walked again.
fn longest(
    best: &mut BTreeMap<NodeKey, usize>,
    node: NodeKey,
    links: &Links,
    of_next: bool,
    latency: impl Fn(NodeKey) -> usize,
) -> usize {
    let mut stack = vec![(node, false)];
    while let Some((key, expanded)) = stack.pop() {
        if best.contains_key(&key) {
            continue;
        }
        let next = links.get(&key).into_iter().flat_map(BTreeMap::keys);
        if expanded {
            let longest = next
                .map(|&n| best[&n].saturating_add(latency(if of_next { n } else { key })))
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
