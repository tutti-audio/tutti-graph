//! [`TransactionRecord`]: what undoing an open [transaction](crate::Graph::transaction) puts back.

use crate::graph::NodeWorkAndReadiness;
use crate::nodes::NodeEntry;
use crate::work::{NodeErrors, drop_catching_panic};
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::Declaration;
use tutti_graph_spec::{NodeKey, Wire};

/// The keys and wires edited since a transaction began, each as it was then. What has no entry is
/// as it was. Only what edits touch is recorded, so nothing is copied when a transaction begins.
pub(crate) struct TransactionRecord<F: Float> {
    /// Each key added or removed since, with what was under it when the transaction began.
    pub(crate) keys_before: BTreeMap<NodeKey, Option<RemovedEntry<F>>>,
    /// Each wire an edit touched since, and whether it was there when the transaction began.
    pub(crate) wires_before: BTreeMap<Wire, bool>,
    /// How many works the next commit was to remove when the transaction began.
    pub(crate) removed_work_count: usize,
    /// Whether an edit waited for a commit when the transaction began.
    pub(crate) was_edited: bool,
    /// What takes the errors of the nodes added since, to be served once this is kept.
    pub(crate) added_node_errors: Vec<NodeErrors>,
}

/// What a key stood for before it was removed.
pub(crate) enum RemovedEntry<F: Float> {
    Output(ChannelMap),
    Node(RemovedNode<F>),
}

/// A node taken out of the graph, with all the graph kept of it.
pub(crate) struct RemovedNode<F: Float> {
    pub(crate) declaration: Declaration,
    pub(crate) entry: NodeEntry<F>,
    pub(crate) work_and_readiness: NodeWorkAndReadiness,
}

impl<F: Float> RemovedNode<F> {
    /// Drops what is the app's code, on this thread, and catches each panic.
    pub(crate) fn discard(self) {
        self.work_and_readiness.mark_removed();
        drop_catching_panic(self.entry);
        // Catches its own.
        drop(self.work_and_readiness);
    }
}

impl<F: Float> RemovedEntry<F> {
    pub(crate) fn discard(self) {
        if let Self::Node(node) = self {
            node.discard();
        }
    }
}

impl<F: Float> TransactionRecord<F> {
    pub(crate) const fn new(removed_work_count: usize, was_edited: bool) -> Self {
        Self {
            keys_before: BTreeMap::new(),
            wires_before: BTreeMap::new(),
            removed_work_count,
            was_edited,
            added_node_errors: Vec::new(),
        }
    }

    /// Records that `key` was added. A key removed before keeps what it had at the start.
    pub(crate) fn record_added_key(&mut self, key: NodeKey) {
        self.keys_before.entry(key).or_insert(None);
    }

    /// Records that `key` was removed, `removed` being what it stood for. That is kept if it was
    /// there when the transaction began. Otherwise no undo brings it back, and it is returned to
    /// be discarded.
    #[must_use]
    pub(crate) fn record_removed_key(
        &mut self,
        key: NodeKey,
        removed: RemovedEntry<F>,
    ) -> Option<RemovedEntry<F>> {
        match self.keys_before.entry(key) {
            Entry::Vacant(vacant) => {
                vacant.insert(Some(removed));
                None
            }
            Entry::Occupied(_) => Some(removed),
        }
    }

    /// Records an edit of `wire`, which was there before the edit if `was_there`. Only the first
    /// edit of a wire tells what was there at the start.
    pub(crate) fn record_wire_edit(&mut self, wire: Wire, was_there: bool) {
        self.wires_before.entry(wire).or_insert(was_there);
    }

    /// Takes over the record of a transaction inside this one that is kept, so that undoing this
    /// one undoes that one too. What this record knows of a key or wire is older, and stays.
    pub(crate) fn append(&mut self, inner: Self) {
        self.added_node_errors.extend(inner.added_node_errors);
        for (key, before) in inner.keys_before {
            match before {
                Some(removed) => {
                    if let Some(removed) = self.record_removed_key(key, removed) {
                        removed.discard();
                    }
                }
                None => self.record_added_key(key),
            }
        }
        for (wire, was_there) in inner.wires_before {
            self.record_wire_edit(wire, was_there);
        }
    }

    /// Lets go of what the edits removed, once no transaction is left that could bring it back.
    pub(crate) fn discard(self) {
        for removed in self.keys_before.into_values().flatten() {
            removed.discard();
        }
    }
}
