//! [`Lifetimes`]: when each event wire entered the graph, and the wires that left it while their
//! events are still on the way.

use crate::wire::Port;
use core::cmp::Ordering;
use std::collections::BTreeMap;
use tutti_graph_node::{EventSink, EventSource, Rate};
use tutti_rt_seqlock::Generation;
use tutti_units::Samples;

/// The plans whose events a delayed event wire delivers, from a first plan to a last one.
///
/// A graph is compiled again after each edit, and each plan has a number, its *generation*. A delay
/// line remembers which plan put each event in it. That way no event is delivered twice or lost
/// when a wire's delay changes, and a new wire never delivers events sent before it existed.
///
/// A bound that is `None` is open. [`ALL`](Self::ALL) delivers every event. Generations wrap
/// round, so a range must span fewer than `2^31` plans.
///
/// The ordering of ranges is only for use as a map key. It says nothing about time.
///
/// # Examples
///
/// ```
/// use tutti_graph_spec::GenerationRange;
/// use tutti_rt_seqlock::Generation;
///
/// let range = GenerationRange::starting_at(Generation::new(5));
/// assert!(!range.contains(Generation::new(4)));
/// assert!(range.contains(Generation::new(5)));
/// assert_eq!((range.start(), range.end()), (Some(Generation::new(5)), None));
/// assert!(GenerationRange::default().contains(Generation::new(4)));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GenerationRange {
    since: Option<Generation>,
    until: Option<Generation>,
}

/// [`ALL`](GenerationRange::ALL).
impl Default for GenerationRange {
    fn default() -> Self {
        Self::ALL
    }
}

impl GenerationRange {
    /// Every plan.
    pub const ALL: Self = Self {
        since: None,
        until: None,
    };

    /// Creates the range from `start` on: that of a wire that entered the plan of generation
    /// `start`.
    ///
    /// See [`GenerationRange`] for an example.
    #[must_use]
    pub const fn starting_at(start: Generation) -> Self {
        Self {
            since: Some(start),
            until: None,
        }
    }

    /// Returns the first plan whose events are delivered, or `None` for no lower bound.
    ///
    /// See [`GenerationRange`] for an example.
    #[must_use]
    pub const fn start(self) -> Option<Generation> {
        self.since
    }

    /// Returns the last plan whose events are delivered, or `None` while the wire is connected.
    ///
    /// See [`GenerationRange`] for an example.
    #[must_use]
    pub const fn end(self) -> Option<Generation> {
        self.until
    }

    /// Returns whether an event that a plan of `generation` put in the line is delivered.
    ///
    /// See [`GenerationRange`] for an example.
    #[must_use]
    pub const fn contains(self, generation: Generation) -> bool {
        let after = match self.since {
            Some(since) => generation.has_reached(since),
            None => true,
        };
        let before = match self.until {
            Some(until) => until.has_reached(generation),
            None => true,
        };
        after && before
    }

    fn key(self) -> (Option<u32>, Option<u32>) {
        (
            self.since.map(Generation::get),
            self.until.map(Generation::get),
        )
    }
}

impl Ord for GenerationRange {
    fn cmp(&self, other: &Self) -> Ordering {
        self.key().cmp(&other.key())
    }
}

impl PartialOrd for GenerationRange {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// A removed event wire whose events may still be on their way.
///
/// It delivers, `length` frames late, the events sent over it while it was connected. Its sink
/// counts its rate until the graph drops it, once the last event has left.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DrainingWire {
    source: Port<EventSource>,
    sink: Port<EventSink>,
    length: Samples,
    rate: Rate,
    generations: GenerationRange,
}

impl DrainingWire {
    /// Creates the wire from `from` to `to`.
    ///
    /// `length` is its delay in frames, and `rate` the most events its sink got over it in one
    /// span. `since` is the generation of the first plan it was in (`None` for every earlier one),
    /// and `until` that of the last.
    ///
    /// See [`Lifetimes`] for an example.
    #[must_use]
    pub fn new<S: Into<EventSource>, K: Into<EventSink>>(
        from: Port<S>,
        to: Port<K>,
        length: Samples,
        rate: Rate,
        since: Option<Generation>,
        until: Generation,
    ) -> Self {
        Self {
            source: from.to_end(),
            sink: to.to_end(),
            length,
            rate,
            generations: GenerationRange {
                since,
                until: Some(until),
            },
        }
    }

    /// Returns the source the wire started at.
    #[must_use]
    pub const fn source(&self) -> Port<EventSource> {
        self.source
    }

    /// Returns the sink the wire ends at.
    #[must_use]
    pub const fn sink(&self) -> Port<EventSink> {
        self.sink
    }

    /// Returns how late it delivers, in frames. A wire with 0 has no delay line and delivers
    /// nothing more.
    #[must_use]
    pub const fn length(&self) -> Samples {
        self.length
    }

    /// Returns the most events its sink got over it in one span.
    #[must_use]
    pub const fn rate(&self) -> Rate {
        self.rate
    }

    /// Returns the plans whose events it delivers.
    #[must_use]
    pub const fn generations(&self) -> GenerationRange {
        self.generations
    }
}

/// What earlier plans leave behind: when each connected event wire entered, and the draining wires.
///
/// A compiler and [`Plan::verify`](crate::Plan::verify) take it. A graph compiled for the first
/// time passes [`Lifetimes::new`].
///
/// # Examples
///
/// A wire connected in plan 3, and one removed after plan 5:
///
/// ```
/// use tutti_graph_node::{Declaration, Rate};
/// use tutti_graph_spec::{DrainingWire, GenerationRange, Lifetimes, NodeKey, Port};
/// use tutti_rt_seqlock::Generation;
/// use tutti_units::Samples;
///
/// let mut declaration = Declaration::new();
/// let out = declaration.event_output(tutti_graph_node::FixedRate::ZERO);
/// let input = declaration.event_input();
/// let (from, to) = (Port::new(NodeKey::new(1), out), Port::new(NodeKey::new(2), input));
///
/// let mut lifetimes = Lifetimes::new();
/// lifetimes.record_connection(from, to, Generation::new(3));
/// assert_eq!(lifetimes.generations(from, to), GenerationRange::starting_at(Generation::new(3)));
///
/// let old = DrainingWire::new(from, to, Samples::new(64), Rate::new(4), None, Generation::new(5));
/// lifetimes.add_draining(old);
/// assert_eq!(lifetimes.draining().count(), 1);
/// assert_eq!(lifetimes.draining_into(to).count(), 1);
/// assert_eq!(lifetimes.draining_from(from).count(), 1);
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Lifetimes {
    since: BTreeMap<(Port<EventSource>, Port<EventSink>), Generation>,
    draining: Vec<DrainingWire>,
}

impl Lifetimes {
    /// Creates an empty record: no wire with a generation and no draining wire.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            since: BTreeMap::new(),
            draining: Vec::new(),
        }
    }

    /// Records that the wire from `from` to `to` entered the plan of generation `since`.
    ///
    /// See [`Lifetimes`] for an example.
    pub fn record_connection<S: Into<EventSource>, K: Into<EventSink>>(
        &mut self,
        from: Port<S>,
        to: Port<K>,
        since: Generation,
    ) {
        self.since.insert((from.to_end(), to.to_end()), since);
    }

    /// Returns the plans whose events the connected wire from `from` to `to` delivers.
    ///
    /// A wire with no record delivers every plan's. See [`Lifetimes`] for an example.
    #[must_use]
    pub fn generations<S: Into<EventSource>, K: Into<EventSink>>(
        &self,
        from: Port<S>,
        to: Port<K>,
    ) -> GenerationRange {
        self.since
            .get(&(from.to_end(), to.to_end()))
            .map_or(GenerationRange::ALL, |&since| {
                GenerationRange::starting_at(since)
            })
    }

    /// Adds a draining wire. See [`Lifetimes`] for an example.
    pub fn add_draining(&mut self, wire: DrainingWire) {
        self.draining.push(wire);
    }

    /// Returns every draining wire, in the order they were added.
    pub fn draining(&self) -> impl ExactSizeIterator<Item = &DrainingWire> + '_ {
        self.draining.iter()
    }

    /// Returns the draining wires into `port`. See [`Lifetimes`] for an example.
    pub fn draining_into<K: Into<EventSink>>(
        &self,
        port: Port<K>,
    ) -> impl Iterator<Item = &DrainingWire> + '_ {
        let port = port.to_end();
        self.draining.iter().filter(move |wire| wire.sink == port)
    }

    /// Returns the draining wires from `port`. See [`Lifetimes`] for an example.
    pub fn draining_from<S: Into<EventSource>>(
        &self,
        port: Port<S>,
    ) -> impl Iterator<Item = &DrainingWire> + '_ {
        let port = port.to_end();
        self.draining.iter().filter(move |wire| wire.source == port)
    }
}
