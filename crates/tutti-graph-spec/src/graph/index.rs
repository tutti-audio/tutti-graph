//! What a [`Graph`](crate::Graph) derives from its wires: the index of the sources into each input
//! port and the node-to-node adjacency its cycle and latency searches walk.

use crate::kind::Kind;
use crate::wire::{AnyWire, NodeKey, Port, Wire};
use std::collections::{BTreeMap, BTreeSet};

/// For each node, the nodes at the other end of its wires, with the number of wires to each.
type Links = BTreeMap<NodeKey, BTreeMap<NodeKey, usize>>;

/// The wires of one kind, with the index of the sources of each input port they lead into.
///
/// [`insert`](Self::insert) and [`remove`](Self::remove) are the only updates, so `into` is a
/// function of `set`.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Wires<K: Kind> {
    pub(super) set: BTreeSet<Wire<K::Out, K::In>>,
    /// For each input port, the output ports wired to it.
    pub(super) into: BTreeMap<Port<K::In>, BTreeSet<Port<K::Out>>>,
}

impl<K: Kind> Default for Wires<K> {
    fn default() -> Self {
        Self {
            set: BTreeSet::new(),
            into: BTreeMap::new(),
        }
    }
}

impl<K: Kind> Wires<K> {
    /// Adds `wire` and reports whether it was new.
    pub(super) fn insert(&mut self, wire: Wire<K::Out, K::In>) -> bool {
        let new = self.set.insert(wire);
        if new {
            self.into.entry(wire.to).or_default().insert(wire.from);
        }
        new
    }

    /// Drops `wire` and reports whether it was there.
    pub(super) fn remove(&mut self, wire: Wire<K::Out, K::In>) -> bool {
        let there = self.set.remove(&wire);
        if there && let Some(sources) = self.into.get_mut(&wire.to) {
            sources.remove(&wire.from);
            if sources.is_empty() {
                self.into.remove(&wire.to);
            }
        }
        there
    }

    /// The wires into the input `port`, in the order of their sources.
    pub(super) fn wires_into(
        &self,
        port: Port<K::In>,
    ) -> impl Iterator<Item = Wire<K::Out, K::In>> {
        let sources = self.into.get(&port).into_iter().flatten().copied();
        sources.map(move |from| Wire::new(from, port))
    }

    /// The wires that leave or enter the node `key`.
    pub(super) fn touching(&self, key: NodeKey) -> Vec<Wire<K::Out, K::In>> {
        self.set
            .iter()
            .copied()
            .filter(|w| w.from.key == key || w.to.key == key)
            .collect()
    }
}

/// The graph of nodes the cycle and latency searches walk, derived from the wires of a `Graph`.
///
/// [`insert`](Self::insert) and [`remove`](Self::remove) are the only updates, so the maps are a
/// function of the wires they were given.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Adjacency {
    /// For each node, the nodes its wires lead to, with the number of wires to each.
    successors: Links,
    /// The same wires from the other end: for each node, the nodes with a wire to it, and how many.
    predecessors: Links,
}

impl Adjacency {
    /// Records the new wire `wire` in both maps.
    pub(super) fn insert(&mut self, wire: AnyWire) {
        let (from, to) = wire.keys();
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

    /// Drops the wire `wire`, which was recorded, from both maps.
    pub(super) fn remove(&mut self, wire: AnyWire) {
        let (from, to) = wire.keys();
        drop_link(&mut self.successors, from, to);
        drop_link(&mut self.predecessors, to, from);
    }

    /// The arrival `a(node)`: the largest, over the wires into `node`, of the arrival of the
    /// wire's source plus its latency, or 0 with no wire in. Each node upstream is visited once.
    /// `latency` is the frames of the latency a node states.
    pub(super) fn arrival(&self, node: NodeKey, latency: impl Fn(NodeKey) -> usize) -> usize {
        longest(node, &self.predecessors, true, latency)
    }

    /// The largest sum of the latencies of the nodes along a path from `node`, the path's last
    /// node left out, or 0 for a node with no wire out. Each node downstream is visited once.
    pub(super) fn reach(&self, node: NodeKey, latency: impl Fn(NodeKey) -> usize) -> usize {
        longest(node, &self.successors, false, latency)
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
/// and of the node it leaves otherwise. A postorder walk, each node visited once.
fn longest(
    node: NodeKey,
    links: &Links,
    of_next: bool,
    latency: impl Fn(NodeKey) -> usize,
) -> usize {
    let mut best: BTreeMap<NodeKey, usize> = BTreeMap::new();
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
