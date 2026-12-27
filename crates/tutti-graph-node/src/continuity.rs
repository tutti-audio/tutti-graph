//! [`Continuity`], by which one node carries on another.

use core::sync::atomic::{AtomicU64, Ordering};

/// What makes two nodes one node, as far as their wires go.
///
/// Set it with [`Declaration::set_continuity`](crate::Declaration::set_continuity) on each node
/// that runs one thing, such as the successive nodes of one plugin. When such a node is replaced
/// **under the same key** by another of the same `Continuity`, the graph treats it as the same
/// node:
///
/// - events on their way over its wires still arrive;
/// - the old node gets no [final call](crate::Processor::end), so notes it sent go on;
/// - its event outputs count what was sent just before against the same rate.
///
/// A wire the same edit removes is released by the old node, if it asked for a final call, since it
/// is the one that sent what may still sound at the other end. A wire that a later commit removes
/// is the new node's to release, with what the old one left sounding over it, and only if the new
/// node asked for a final call: otherwise such a note stays on. What the new node sends and
/// releases is its own concern: which notes the old one started, the new one knows only if the two
/// share that state.
///
/// Each call of [`new`](Self::new) returns a different value.
///
/// # Examples
///
/// ```
/// use tutti_graph_node::{Continuity, Declaration};
///
/// let plugin = Continuity::new();
/// assert_ne!(plugin, Continuity::new());
///
/// let mut declaration = Declaration::new();
/// declaration.set_continuity(plugin);
/// assert_eq!(declaration.continuity(), Some(plugin));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Continuity(u64);

#[expect(
    clippy::new_without_default,
    reason = "a default that differs at each call would be a surprise"
)]
impl Continuity {
    /// Creates a value that no other call has returned.
    #[must_use]
    pub fn new() -> Self {
        static NEXT_CONTINUITY: AtomicU64 = AtomicU64::new(0);
        Self(NEXT_CONTINUITY.fetch_add(1, Ordering::Relaxed))
    }
}
