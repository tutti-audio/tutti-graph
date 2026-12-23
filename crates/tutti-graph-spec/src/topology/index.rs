//! [`TopologyIndex`]: what a `Topology` derives from its wires, kept in step with them.

use crate::wire::{NodeKey, Port, Wire};
use std::collections::{BTreeMap, BTreeSet};
use tutti_graph_node::{AudioSink, AudioSource, EventSink, EventSource};

/// For each node, the nodes it is linked to and how many wires make the link.
type Links = BTreeMap<NodeKey, BTreeMap<NodeKey, usize>>;

/// The sources of each sink, and the links between nodes in both directions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct TopologyIndex {
    audio_sources: BTreeMap<Port<AudioSink>, BTreeSet<Port<AudioSource>>>,
    event_sources: BTreeMap<Port<EventSink>, BTreeSet<Port<EventSource>>>,
    successors: Links,
    predecessors: Links,
}

impl TopologyIndex {
    /// Adds the entries of `wire`.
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

    /// Removes the entries of `wire`, which the graph had.
    pub(super) fn remove_wire(&mut self, wire: Wire) {
        match wire {
            Wire::Audio { from, to } => drop_source(&mut self.audio_sources, to, from),
            Wire::Event { from, to } => drop_source(&mut self.event_sources, to, from),
        }
        let (from, to) = wire.endpoints();
        drop_link(&mut self.successors, from, to);
        drop_link(&mut self.predecessors, to, from);
    }

    /// The sources wired to the audio sink `port`, in port order.
    pub(super) fn audio_sources(
        &self,
        port: Port<AudioSink>,
    ) -> impl Iterator<Item = Port<AudioSource>> {
        self.audio_sources.get(&port).into_iter().flatten().copied()
    }

    /// The sources wired to the event sink `port`, in port order.
    pub(super) fn event_sources(
        &self,
        port: Port<EventSink>,
    ) -> impl Iterator<Item = Port<EventSource>> {
        self.event_sources.get(&port).into_iter().flatten().copied()
    }

    /// The nodes with a wire into `node`, in key order, each once.
    pub(super) fn predecessors(&self, node: NodeKey) -> impl Iterator<Item = NodeKey> + '_ {
        self.predecessors
            .get(&node)
            .into_iter()
            .flat_map(BTreeMap::keys)
            .copied()
    }

    /// Whether a path of wires leads from `start` to `target`; a node reaches itself.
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

    /// `nodes` in topological order, the smallest key first among those ready (Kahn's algorithm).
    ///
    /// The wires form no cycle, so every node is placed.
    pub(super) fn order(&self, nodes: impl IntoIterator<Item = NodeKey>) -> Vec<NodeKey> {
        let mut waiting: BTreeMap<NodeKey, usize> = nodes
            .into_iter()
            .map(|node| (node, self.predecessors.get(&node).map_or(0, BTreeMap::len)))
            .collect();
        let mut ready: BTreeSet<NodeKey> = waiting
            .iter()
            .filter(|&(_, &count)| count == 0)
            .map(|(&node, _)| node)
            .collect();
        let mut order = Vec::with_capacity(waiting.len());
        while let Some(node) = ready.pop_first() {
            order.push(node);
            for next in self
                .successors
                .get(&node)
                .into_iter()
                .flat_map(BTreeMap::keys)
            {
                if let Some(count) = waiting.get_mut(next) {
                    *count -= 1;
                    if *count == 0 {
                        ready.insert(*next);
                    }
                }
            }
        }
        order
    }
}

/// Removes `from` from the sources of `port`, and the entry when it is the last.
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

/// Counts one wire less between `node` and `other`, and drops the link at zero.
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
