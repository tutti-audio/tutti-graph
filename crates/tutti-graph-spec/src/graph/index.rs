//! What a [`Graph`](crate::Graph) derives from its wires: the sources of each input port and the
//! node-to-node links its cycle and latency searches walk.

use super::latency_frames;
use crate::wire::{NodeKey, Port, Wire};
use std::collections::{BTreeMap, BTreeSet};
use tutti_graph_node::{AudioInput, AudioOutput, Declaration, EventInput, EventOutput};

/// For each node, the nodes at the other end of its wires, with the number of wires to each.
type Links = BTreeMap<NodeKey, BTreeMap<NodeKey, usize>>;

/// What a [`Graph`](crate::Graph) derives from its wires: the sources of each input port, in
/// source order, and the node-to-node links its cycle and latency searches walk.
///
/// [`add_wire`](Self::add_wire) and [`remove_wire`](Self::remove_wire) are the only updates, so every map is a
/// function of the wires it was given.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct GraphIndex {
    /// For each audio input port, the audio output ports wired to it.
    audio_sources: BTreeMap<Port<AudioInput>, BTreeSet<Port<AudioOutput>>>,
    /// For each event input port, the event output ports wired to it.
    event_sources: BTreeMap<Port<EventInput>, BTreeSet<Port<EventOutput>>>,
    /// For each node, the nodes its wires lead to, with the number of wires to each.
    successors: Links,
    /// The same wires from the other end: for each node, the nodes with a wire to it, and how many.
    predecessors: Links,
}

impl GraphIndex {
    /// Records the new wire `wire`.
    pub(super) fn add_wire(&mut self, wire: Wire) {
        match wire {
            Wire::Audio { from, to } => self.audio_sources.entry(to).or_default().insert(from),
            Wire::Event { from, to } => self.event_sources.entry(to).or_default().insert(from),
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
    pub(super) fn remove_wire(&mut self, wire: Wire) {
        match wire {
            Wire::Audio { from, to } => drop_source(&mut self.audio_sources, to, from),
            Wire::Event { from, to } => drop_source(&mut self.event_sources, to, from),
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
        self.audio_sources.get(&port).into_iter().flatten().copied()
    }

    /// The output ports wired to the event input `port`, in source order.
    pub(super) fn event_sources(
        &self,
        port: Port<EventInput>,
    ) -> impl Iterator<Item = Port<EventOutput>> {
        self.event_sources.get(&port).into_iter().flatten().copied()
    }

    /// The arrival `a(node)`: the largest, over the wires into `node`, of the arrival of the
    /// wire's source plus its latency, or 0 with no wire in. Each node upstream is visited once.
    pub(super) fn arrival(
        &self,
        node: NodeKey,
        declarations: &BTreeMap<NodeKey, Declaration>,
    ) -> usize {
        let mut arrivals = BTreeMap::new();
        self.add_arrivals(&mut arrivals, node, declarations);
        arrivals[&node]
    }

    /// The arrival of each of `nodes`, and of every node upstream of them: the walks of all the
    /// nodes share one table, so each node is visited once in all.
    pub(super) fn arrivals(
        &self,
        nodes: impl IntoIterator<Item = NodeKey>,
        declarations: &BTreeMap<NodeKey, Declaration>,
    ) -> BTreeMap<NodeKey, usize> {
        let mut arrivals = BTreeMap::new();
        for node in nodes {
            self.add_arrivals(&mut arrivals, node, declarations);
        }
        arrivals
    }

    /// The largest sum of the latencies of the nodes along a path from `node`, the path's last
    /// node left out, or 0 for a node with no wire out. Each node downstream is visited once.
    pub(super) fn reach(
        &self,
        node: NodeKey,
        declarations: &BTreeMap<NodeKey, Declaration>,
    ) -> usize {
        let mut reaches = BTreeMap::new();
        for visited in postorder(&self.successors, node, &reaches) {
            let latency = latency_frames(declarations, visited);
            let mut reach = 0;
            for &next in self
                .successors
                .get(&visited)
                .into_iter()
                .flat_map(BTreeMap::keys)
            {
                reach = reach.max(reaches[&next].saturating_add(latency));
            }
            reaches.insert(visited, reach);
        }
        reaches[&node]
    }

    /// Adds to `arrivals` the arrival of `node` and of each node upstream of it that `arrivals`
    /// lacks.
    fn add_arrivals(
        &self,
        arrivals: &mut BTreeMap<NodeKey, usize>,
        node: NodeKey,
        declarations: &BTreeMap<NodeKey, Declaration>,
    ) {
        for visited in postorder(&self.predecessors, node, arrivals) {
            let mut arrival = 0;
            for &source in self
                .predecessors
                .get(&visited)
                .into_iter()
                .flat_map(BTreeMap::keys)
            {
                let through_source =
                    arrivals[&source].saturating_add(latency_frames(declarations, source));
                arrival = arrival.max(through_source);
            }
            arrivals.insert(visited, arrival);
        }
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

/// The nodes `start` reaches along `links`, and `start`, that `done` lacks: each once, and each
/// after every node it links to. A depth-first search that emits a node when it leaves it.
fn postorder(links: &Links, start: NodeKey, done: &BTreeMap<NodeKey, usize>) -> Vec<NodeKey> {
    let mut order = Vec::new();
    let mut entered = BTreeSet::new();
    let mut stack = vec![(start, false)];
    while let Some((node, leaving)) = stack.pop() {
        if leaving {
            order.push(node);
            continue;
        }
        if done.contains_key(&node) || !entered.insert(node) {
            continue;
        }
        stack.push((node, true));
        for &next in links.get(&node).into_iter().flat_map(BTreeMap::keys) {
            stack.push((next, false));
        }
    }
    order
}
