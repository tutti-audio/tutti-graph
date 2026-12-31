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
    /// Whether sound that is on its way through the graph, in the delay of a wire or in a node, can
    /// come out at another time once this commit runs, or not at all. A sound that was fed in
    /// before it is then not heard when the graph before it said.
    ///
    /// It is `true` when, against the graph that runs or will have run when the renderer takes this
    /// one:
    ///
    /// - a node is gone, or another was added under its key;
    /// - any wire is gone, of audio or of events, whatever else is wired in its place;
    /// - a wire, or the way to an output, is delayed longer or shorter, to line it up with the
    ///   latest path;
    /// - an output that is delayed had one audio wire, and now has a second one.
    ///
    /// Added nodes, outputs and wires otherwise leave it `false`. A value that a node reads through
    /// a handle is no edit of the graph. A commit that replaced one the renderer never ran is
    /// compared with what was before the two. A commit that sends nothing, as there is no edit,
    /// answers for itself alone: `false`, also while the graph on its way interrupts sound.
    pub interrupts_sound: bool,
}

impl Commit {
    /// Creates what one commit sent. A graph makes these itself: this is for code that stands in
    /// for one, such as a test of what follows a graph's commits.
    ///
    /// It [interrupts no sound](Self::interrupts_sound).
    ///
    /// See [`Commit`] for an example.
    #[must_use]
    pub const fn new(generation: Generation, replaced: Option<Generation>) -> Self {
        Self {
            generation,
            replaced,
            interrupts_sound: false,
        }
    }

    /// Returns this commit with [`interrupts_sound`](Self::interrupts_sound) set, for code that
    /// stands in for a graph.
    ///
    /// ```
    /// use tutti_graph_node::Commit;
    /// use tutti_graph_node::tutti_rt_seqlock::Generation;
    ///
    /// let commit = Commit::new(Generation::new(3), None).with_interrupts_sound(true);
    /// assert!(commit.interrupts_sound);
    /// ```
    #[must_use]
    pub const fn with_interrupts_sound(mut self, interrupts_sound: bool) -> Self {
        self.interrupts_sound = interrupts_sound;
        self
    }
}
