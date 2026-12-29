//! [`Commit`], what one commit of a graph sent.

use tutti_rt_seqlock::Generation;

/// What one commit of a graph sent: `tutti-graph`'s `Graph::commit` returns it.
///
/// # Examples
///
/// ```
/// use tutti_graph_node::Commit;
/// use tutti_graph_node::tutti_rt_seqlock::Generation;
///
/// let commit = Commit::new(Generation::new(3), Some(Generation::new(2)));
/// assert_eq!(commit.generation, Generation::new(3));
/// assert_eq!(commit.replaced, Some(Generation::new(2)));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Commit {
    /// The ticket of the graph as this commit left it, to ask `Graph::is_running` with.
    pub generation: Generation,
    /// The ticket of an earlier commit that this one took the place of, which the renderer never
    /// runs. `Graph::is_running` says `true` for it once it runs this one or a later one.
    pub replaced: Option<Generation>,
}

impl Commit {
    /// Creates what one commit sent. A graph makes these itself: this is for code that stands in
    /// for one, such as a test of what follows a graph's commits.
    ///
    /// See [`Commit`] for an example.
    #[must_use]
    pub const fn new(generation: Generation, replaced: Option<Generation>) -> Self {
        Self {
            generation,
            replaced,
        }
    }
}
