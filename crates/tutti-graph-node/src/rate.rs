//! Event rates: what a node says about its event outputs, and what a graph computes from that.

// A rate bounds a stream of events: at most so many in any window of `max_block` consecutive
// frames. A bound per window, not per call, holds whatever the block lengths are, and a span of
// `frames` frames holds at most `rate * frames.div_ceil(max_block)`. A node states the rate of
// each event output, fixed or relative (as synchronous dataflow states what an actor produces per
// firing), and the graph computes every port's rate from the wiring in one pass in wire order (the
// affine transform of an arrival curve in network calculus). A node never states the rate of its
// inputs: that follows from what is wired to them.

use crate::port::EventSink;
use tutti_units::Unit;

/// The most events a stream holds in any span of [`max_block`] frames.
///
/// A graph computes one for every event port and sizes its buffers from it, so nothing grows on
/// the audio thread.
///
/// The limit is per span, not per call. So it holds whatever the block lengths are.
///
/// A node states the rate of each of its outputs as an [`OutputRate`]. The graph then adds them up
/// along the wires: where two wires meet, their rates add.
///
/// The arithmetic stops at [`Rate::SATURATED`], which is too large for any buffer, and a graph
/// refuses a wiring that reaches it:
///
/// ```
/// use tutti_graph_node::Rate;
///
/// assert_eq!(Rate::new(3).saturating_add(Rate::new(4)), Rate::new(7));
/// assert_eq!(Rate::new(7).get(), 7);
/// assert!(Rate::SATURATED.saturating_add(Rate::new(1)).is_saturated());
/// ```
///
/// [`max_block`]: crate::RenderConfig::max_block
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Rate(u64);

impl Rate {
    /// No event.
    pub const ZERO: Self = Self(0);

    /// The largest value: a rate too large to count.
    pub const SATURATED: Self = Self(u64::MAX);

    /// Creates a rate of `events` events. See [`Rate`] for an example.
    #[must_use]
    pub const fn new(events: u64) -> Self {
        Self(events)
    }

    /// Returns the number of events.
    ///
    /// See [`Rate`] for an example.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Returns whether the arithmetic stopped at [`Rate::SATURATED`].
    ///
    /// See [`Rate`] for an example.
    #[must_use]
    pub const fn is_saturated(self) -> bool {
        self.0 == u64::MAX
    }

    /// Returns the rate of two streams merged, stopping at [`Rate::SATURATED`].
    ///
    /// See [`Rate`] for an example.
    #[must_use]
    pub const fn saturating_add(self, other: Self) -> Self {
        Self(self.0.saturating_add(other.0))
    }

    /// Returns the rate when every event becomes `factor` events, stopping at [`Rate::SATURATED`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::Rate;
    ///
    /// // Each note becomes a chord of three.
    /// assert_eq!(Rate::new(10).saturating_mul(3), Rate::new(30));
    /// ```
    #[must_use]
    pub const fn saturating_mul(self, factor: u32) -> Self {
        Self(self.0.saturating_mul(factor as u64))
    }
}

impl From<FixedRate> for Rate {
    fn from(rate: FixedRate) -> Self {
        Self(u64::from(rate.get()))
    }
}

/// A node's own event rate, from 0 to 1,048,576.
///
/// Use it for a node that is the source of its events, such as a sequencer or a keyboard. It is
/// the most events the node sends in any span of one largest block.
///
/// A node that knows its events per second works this out from the largest block in
/// [`prepare`](crate::Node::prepare).
///
/// The upper limit keeps one output's buffer at 24 MiB at most (24 bytes an event).
///
/// ```
/// use tutti_graph_node::FixedRate;
///
/// assert_eq!(FixedRate::new(256).map(FixedRate::get), Some(256));
/// assert_eq!(FixedRate::new(FixedRate::MAX.get() + 1), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Unit)]
#[unit(range(min = 0, max = 1_048_576))]
pub struct FixedRate(u32);

impl FixedRate {
    /// No event: an output that never sends, or an in-place port that adds none.
    pub const ZERO: Self = Self(0);
}

/// A rate that grows with what arrives at the node's event inputs.
///
/// Use it for a node that passes events on or makes several from one. It is a constant, plus a
/// factor times the rate of each input named.
///
/// | Node | Rate |
/// |---|---|
/// | transposer | 0 + 1 × input |
/// | three-note chord | 0 + 3 × input |
/// | merge of two inputs | 0 + 1 × first + 1 × second |
///
/// # Examples
///
/// ```
/// use tutti_graph_node::{Declaration, FixedRate, Rate, RelativeRate};
///
/// // Three notes out for each note in, and one more event of its own.
/// let mut declaration = Declaration::new();
/// let notes = declaration.event_input();
/// let chord = RelativeRate::new(FixedRate::new(1).unwrap()).with_term(notes, 3);
/// declaration.event_output(chord.clone());
/// assert_eq!(chord.apply(|_| Rate::new(10)), Rate::new(31));
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RelativeRate {
    constant: FixedRate,
    terms: Vec<(EventSink, u32)>,
}

impl RelativeRate {
    /// Creates a rate of `constant` events, with no input named yet.
    ///
    /// See [`RelativeRate`] for an example.
    #[must_use]
    pub const fn new(constant: FixedRate) -> Self {
        Self {
            constant,
            terms: Vec::new(),
        }
    }

    /// Adds `factor` events out for every event that arrives at `input`.
    ///
    /// `input` is an event input or in-place event port of the same node.
    /// [`Declaration::check`](crate::Declaration::check) refuses one the node does not have, or one
    /// named twice. See [`RelativeRate`] for an example.
    #[must_use]
    pub fn with_term(mut self, input: impl Into<EventSink>, factor: u32) -> Self {
        self.terms.push((input.into(), factor));
        self
    }

    /// Returns the constant.
    #[must_use]
    pub const fn constant(&self) -> FixedRate {
        self.constant
    }

    /// Returns each input and its factor, in the order they were added.
    pub fn terms(&self) -> impl ExactSizeIterator<Item = (EventSink, u32)> + Clone + '_ {
        self.terms.iter().copied()
    }

    /// Returns the rate when `rate_of(input)` events arrive at each input.
    ///
    /// The result stops at [`Rate::SATURATED`]. See [`RelativeRate`] for an example.
    #[must_use]
    pub fn apply(&self, mut rate_of: impl FnMut(EventSink) -> Rate) -> Rate {
        self.terms
            .iter()
            .fold(Rate::from(self.constant), |sum, &(input, factor)| {
                sum.saturating_add(rate_of(input).saturating_mul(factor))
            })
    }
}

/// The rate a node gives an event output: its own, or one that follows its inputs.
///
/// A [`FixedRate`] and a [`RelativeRate`] both convert into it, so
/// [`event_output`](crate::Declaration::event_output) takes either.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum OutputRate {
    /// The output's own rate.
    Fixed(FixedRate),
    /// A rate that follows the node's event inputs.
    Relative(RelativeRate),
}

impl OutputRate {
    /// Returns the output's rate when `rate_of(input)` events arrive at each input.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::{FixedRate, OutputRate, Rate};
    ///
    /// // A rate of the node's own does not look at the inputs.
    /// let rate = OutputRate::from(FixedRate::new(8).unwrap());
    /// assert_eq!(rate.apply(|_| Rate::new(100)), Rate::new(8));
    /// ```
    #[must_use]
    pub fn apply(&self, rate_of: impl FnMut(EventSink) -> Rate) -> Rate {
        match self {
            Self::Fixed(rate) => Rate::from(*rate),
            Self::Relative(rate) => rate.apply(rate_of),
        }
    }
}

impl From<FixedRate> for OutputRate {
    fn from(rate: FixedRate) -> Self {
        Self::Fixed(rate)
    }
}

impl From<RelativeRate> for OutputRate {
    fn from(rate: RelativeRate) -> Self {
        Self::Relative(rate)
    }
}
