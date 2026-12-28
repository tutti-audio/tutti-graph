//! [`Nodes`]: what the graph keeps of each node it added.

use core::time::Duration;
use std::collections::BTreeMap;
use std::sync::Arc;
use tutti_buffers::Float;
use tutti_graph_node::{Continuity, Declaration, Processor};
use tutti_graph_plan::Weights;
use tutti_graph_render::{NodeHandle, NodeMetrics, NodeState};
use tutti_graph_spec::NodeKey;

/// The nodes of the graph, by key.
pub(crate) struct Nodes<F: Float> {
    entries: BTreeMap<NodeKey, NodeEntry<F>>,
    /// How many nodes were added.
    add_count: u64,
    /// The number each continuity got, which every node of it has.
    continuity_add_numbers: BTreeMap<Continuity, u64>,
}

/// A node of the graph: its state, which every instance that runs it shares, its metrics and the
/// number of its add.
pub(crate) struct NodeEntry<F: Float> {
    handle: NodeHandle<F>,
    metrics: NodeMetrics,
    /// A node removed and added again under its key is another node, of another number, unless
    /// both are of one continuity.
    add_number: u64,
}

impl<F: Float> Nodes<F> {
    pub(crate) const fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            add_count: 0,
            continuity_add_numbers: BTreeMap::new(),
        }
    }

    /// Takes the processor of the node added under `key`, a key no node has, whose declaration is
    /// `declaration`.
    pub(crate) fn insert(
        &mut self,
        key: NodeKey,
        processor: Box<dyn Processor<F>>,
        declaration: &Declaration,
    ) {
        self.add_count += 1;
        let add_number = match declaration.continuity() {
            Some(continuity) => *self
                .continuity_add_numbers
                .entry(continuity)
                .or_insert(self.add_count),
            None => self.add_count,
        };
        let (state, metrics) = NodeState::new(processor, declaration);
        self.entries.insert(
            key,
            NodeEntry {
                handle: state.into_handle(),
                metrics,
                add_number,
            },
        );
    }

    /// Takes out the node `key`; `None` for a key of no node, as an output's.
    pub(crate) fn remove(&mut self, key: NodeKey) -> Option<NodeEntry<F>> {
        self.entries.remove(&key)
    }

    /// Puts back the node [`remove`](Self::remove) took out of `key`, with the add number it had.
    pub(crate) fn restore(&mut self, key: NodeKey, entry: NodeEntry<F>) {
        self.entries.insert(key, entry);
    }

    /// The number of the add of the node `key`.
    pub(crate) fn add_number_of(&self, key: NodeKey) -> Option<u64> {
        self.entries.get(&key).map(|entry| entry.add_number)
    }

    /// The metrics of the node `key`.
    pub(crate) fn metrics(&self, key: NodeKey) -> Option<&NodeMetrics> {
        self.entries.get(&key).map(|entry| &entry.metrics)
    }

    /// The time each node's last call took, for the nodes that were measured: the compiler's
    /// weights.
    pub(crate) fn weights(&self) -> Weights {
        self.entries
            .iter()
            .filter_map(|(&key, entry)| {
                let seconds = entry.metrics.last_call_time().get();
                let time = Duration::try_from_secs_f64(seconds).ok()?;
                (!time.is_zero()).then_some((key, time))
            })
            .collect()
    }

    /// The state of each node, shared with every instance that runs it.
    pub(crate) fn handles(&self) -> BTreeMap<NodeKey, NodeHandle<F>> {
        self.entries
            .iter()
            .map(|(&key, entry)| (key, Arc::clone(&entry.handle)))
            .collect()
    }
}
