//! The number of a node in a graph.

use core::fmt;

/// The number you give a node or an output, unique in one graph.
///
/// A graph gives it to the node's [`prepare`](crate::Node::prepare), as
/// [`PrepareContext::key`](crate::PrepareContext::key).
///
/// The numeric order of keys is the graph's standard order. It decides the order in which wires
/// into one port are added up, and in which events from several wires are merged.
///
/// ```
/// use tutti_graph_node::NodeKey;
///
/// assert!(NodeKey::new(9) < NodeKey::new(10));
/// assert_eq!(NodeKey::new(7).get(), 7);
/// assert_eq!(NodeKey::from(7).to_string(), "7");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeKey(u64);

impl NodeKey {
    /// Creates the key with the number `raw`. See [`NodeKey`] for an example.
    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the number of the key.
    ///
    /// See [`NodeKey`] for an example.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl From<u64> for NodeKey {
    fn from(raw: u64) -> Self {
        Self::new(raw)
    }
}

impl From<NodeKey> for u64 {
    fn from(key: NodeKey) -> Self {
        key.get()
    }
}

impl fmt::Display for NodeKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
