//! [`Running`], which says what the renderer runs and since when.

use tutti_rt_seqlock::Generation;
use tutti_units::Frame;

/// What is in force on the audio thread: a ticket, and the first frame rendered with it.
///
/// `tutti-graph`'s `Graph::running` returns one for the running commit. A node's handle can return
/// one for its own settings, so that an app knows from which frame a change is heard.
///
/// # Examples
///
/// ```
/// use tutti_graph_node::Running;
/// use tutti_graph_node::tutti_rt_seqlock::Generation;
/// use tutti_units::Frame;
///
/// let running = Running {
///     generation: Generation::new(2),
///     since: Frame::new(480),
/// };
/// assert!(running.generation.has_reached(Generation::new(1)));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Running {
    /// The ticket of what runs.
    pub generation: Generation,
    /// The first frame rendered with it, counted as the renderer counts its frames.
    pub since: Frame,
}
