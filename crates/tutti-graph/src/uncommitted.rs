//! [`UncommittedEdits`]: what [`Graph::rollback`](crate::Graph::rollback) puts back.

use crate::graph::NodeWorkAndReadiness;
use crate::nodes::NodeEntry;
use crate::work::drop_catching_panic;
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::Declaration;
use tutti_graph_spec::{NodeKey, Wire};

/// The keys and wires edited since the last commit, each as that commit had it. What has no entry
/// is as it was, so an edit costs the same however large the graph is.
pub(crate) struct UncommittedEdits<F: Float> {
    /// Each key added or removed since the last commit, with what that commit had under it.
    pub(crate) edited_keys: BTreeMap<NodeKey, Option<CommittedKey<F>>>,
    /// Each wire an edit touched since the last commit, and whether that commit had it.
    pub(crate) edited_wires: BTreeMap<Wire, bool>,
}

/// What a key stood for at the last commit.
pub(crate) enum CommittedKey<F: Float> {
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
        drop_catching_panic(self.entry);
        drop_catching_panic(self.work_and_readiness.uncommitted_work);
        drop_catching_panic(self.work_and_readiness.readiness);
    }
}

impl<F: Float> CommittedKey<F> {
    pub(crate) fn discard(self) {
        if let Self::Node(node) = self {
            node.discard();
        }
    }
}

impl<F: Float> UncommittedEdits<F> {
    pub(crate) const fn new() -> Self {
        Self {
            edited_keys: BTreeMap::new(),
            edited_wires: BTreeMap::new(),
        }
    }

    /// Records that `key` was added. A key removed before keeps what the last commit had.
    pub(crate) fn record_added_key(&mut self, key: NodeKey) {
        self.edited_keys.entry(key).or_insert(None);
    }

    /// Records that `key` was removed, `removed` being what it stood for. That is kept if the last
    /// commit had it. Otherwise it was added since, no rollback brings it back, and it is returned
    /// to be discarded.
    #[must_use]
    pub(crate) fn record_removed_key(
        &mut self,
        key: NodeKey,
        removed: CommittedKey<F>,
    ) -> Option<CommittedKey<F>> {
        match self.edited_keys.entry(key) {
            Entry::Vacant(vacant) => {
                vacant.insert(Some(removed));
                None
            }
            Entry::Occupied(_) => Some(removed),
        }
    }

    /// Records an edit of `wire`, which was there before the edit if `was_there`. Only the first
    /// edit of a wire since the last commit tells what that commit had.
    pub(crate) fn record_wire_edit(&mut self, wire: Wire, was_there: bool) {
        self.edited_wires.entry(wire).or_insert(was_there);
    }

    /// What the queue knows the work by, of each node the last commit had that is now removed or
    /// replaced.
    pub(crate) fn removed_work_ids(&self) -> impl Iterator<Item = u64> {
        self.edited_keys
            .values()
            .filter_map(|committed| match committed {
                Some(CommittedKey::Node(node)) => node.work_and_readiness.queued_work_id,
                Some(CommittedKey::Output(_)) | None => None,
            })
    }

    /// Lets go of what a commit has replaced.
    pub(crate) fn discard(self) {
        for committed in self.edited_keys.into_values().flatten() {
            committed.discard();
        }
    }
}
