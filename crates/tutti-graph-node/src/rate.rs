//! The rate of an event output: what a node declares ([`OutputRate`]) and what the graph computes
//! from the wiring ([`Rate`]).
//!
//! A rate bounds a stream of events: *at most so many events in any window of `max_block` consecutive
//! frames*, `max_block` being [`RenderConfig::max_block`](crate::RenderConfig::max_block). A bound per
//! window, not per call, holds whatever the block lengths are: a block is at most `max_block` frames, so it
//! holds at most a rate's worth of events, and a span of `frames` frames holds at most
//! `rate × frames.div_ceil(max_block)`. The graph sizes every event buffer and every delay line from it.
//!
//! A node states the rate of each event output in one of two ways, as synchronous dataflow states
//! what an actor produces per firing:
//!
//! - **Fixed** ([`FixedRate`]): a true source, whose rate is its own, such as a sequencer or a
//!   MIDI input.
//! - **Relative** ([`RelativeRate`]): the constant plus, for each term, its factor times the rate of its input, a function of the rates of some of
//!   its event inputs. A transposer is `0 + 1 × input`, a chord of three notes `0 + 3 × input`, and a
//!   merger of two inputs `0 + 1 × first + 1 × second`.
//!
//! The graph computes the rate of every port from the wiring in one pass, in the order of the wires
//! (the graph is acyclic): a sum's rate is the sum of its sources' rates, and a delay keeps its rate.
//! This is the affine transform of an arrival curve in network calculus. A node never states the
//! rate of its inputs: that follows from what is wired to them.

use crate::port::EventSink;
use tutti_units::Unit;

/// A count of events in any window of `max_block` frames, computed by the graph: the rate of an event value.
///
/// Its arithmetic saturates at [`Rate::SATURATED`], which no buffer can hold; the graph refuses a
/// wiring whose rate saturates.
///
/// ```
/// use tutti_graph_node::Rate;
///
/// assert_eq!(Rate::new(3).saturating_add(Rate::new(4)), Rate::new(7));
/// assert!(Rate::SATURATED.saturating_add(Rate::new(1)).is_saturated());
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Rate(u64);

impl Rate {
    /// No event.
    pub const ZERO: Self = Self(0);

    /// The rate past every rate the arithmetic can tell apart.
    pub const SATURATED: Self = Self(u64::MAX);

    /// A rate of `events` events in any window of `max_block` frames.
    #[must_use]
    pub const fn new(events: u64) -> Self {
        Self(events)
    }

    /// The events in any window of `max_block` frames.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }

    /// Whether the arithmetic stopped at [`Rate::SATURATED`].
    #[must_use]
    pub const fn is_saturated(self) -> bool {
        self.0 == u64::MAX
    }

    /// The rate of two streams merged, stopping at [`Rate::SATURATED`].
    #[must_use]
    pub const fn saturating_add(self, other: Self) -> Self {
        Self(self.0.saturating_add(other.0))
    }

    /// The rate of a stream in which every event becomes `factor` events, stopping at
    /// [`Rate::SATURATED`].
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

/// A rate a node states as its own, from `0` to `1_048_576` events in any window of `max_block` frames.
///
/// The bound keeps one declared rate's buffer at `1_048_576 × 24` bytes, 24 MiB (an event is a
/// four-word message and its offset). A node that knows its rate per second computes it from the
/// largest block it gets in [`prepare`](crate::Node::prepare).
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
    /// No event: an output that never emits, or an in-place port that adds none.
    pub const ZERO: Self = Self(0);
}

/// A rate that follows the rates of some of the node's event inputs: the constant plus, for each term, its factor times the rate of its input.
///
/// It is built from the constant with [`new`](Self::new) and one [`plus`](Self::plus) per
/// input. A term names an [`EventSink`], an event input or an in-place event port, of the same node;
/// [`DeclarationBuilder::build`](crate::DeclarationBuilder::build) refuses a term that names a port
/// the node does not have, or one port twice.
///
/// ```
/// use tutti_graph_node::{FixedRate, Rate, RelativeRate};
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::Declaration;
///
/// // A chord of three notes for every note in, and one more event per window.
/// let declaration = Declaration::builder().event_input().build()?;
/// let [notes] = declaration.event_inputs().indices()?;
/// let chord = RelativeRate::new(FixedRate::new(1).unwrap()).plus(notes, 3);
/// assert_eq!(chord.apply(|_| Rate::new(10)), Rate::new(31));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RelativeRate {
    constant: FixedRate,
    terms: Vec<(EventSink, u32)>,
}

impl RelativeRate {
    /// A rate of `constant` events in any window of `max_block` frames, with no term yet.
    #[must_use]
    pub const fn new(constant: FixedRate) -> Self {
        Self {
            constant,
            terms: Vec::new(),
        }
    }

    /// Adds `factor` events out for every event that arrives at `input`.
    #[must_use]
    pub fn plus(mut self, input: impl Into<EventSink>, factor: u32) -> Self {
        self.terms.push((input.into(), factor));
        self
    }

    /// The constant.
    #[must_use]
    pub const fn constant(&self) -> FixedRate {
        self.constant
    }

    /// The terms, in the order [`plus`](Self::plus) added them: each input and its factor.
    pub fn terms(&self) -> impl ExactSizeIterator<Item = (EventSink, u32)> + Clone + '_ {
        self.terms.iter().copied()
    }

    /// The rate when each input arrives at `rate_of(input)`: the constant plus, for each term, its factor times `rate_of(input)`, stopping
    /// at [`Rate::SATURATED`].
    #[must_use]
    pub fn apply(&self, mut rate_of: impl FnMut(EventSink) -> Rate) -> Rate {
        self.terms
            .iter()
            .fold(Rate::from(self.constant), |sum, &(input, factor)| {
                sum.saturating_add(rate_of(input).saturating_mul(factor))
            })
    }
}

/// The rate a node states for an event output: [`Fixed`](Self::Fixed) for a true source,
/// [`Relative`](Self::Relative) for one that follows its inputs.
///
/// Both convert into it, so [`event_output`](crate::DeclarationBuilder::event_output) takes either.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum OutputRate {
    /// The output's own rate.
    Fixed(FixedRate),
    /// A rate that follows the rates of the node's event inputs.
    Relative(RelativeRate),
}

impl OutputRate {
    /// The output's rate when each input arrives at `rate_of(input)`.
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
