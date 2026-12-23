//! [`Lifetimes`]: when each event wire entered the plans, and the wires that left them while their
//! events may still be in the graph.
//!
//! A wire lives from the commit that connects it until its last event has left the graph. A
//! disconnect drains it: a [`DrainingWire`] delivers the events sent over it while it was connected,
//! and its rate counts at its sink until the graph drops it. Every event a line keeps carries the
//! generation of the plan that fed it, and a delay delivers an event only when that generation is
//! one of its wire's ([`GenerationRange`]). So no event is delivered twice or skipped when a wire's length
//! changes, and a wire connected to a line that holds older events never delivers them.

use crate::wire::Port;
use core::cmp::Ordering;
use std::collections::BTreeMap;
use tutti_graph_node::{EventSink, EventSource, Rate};
use tutti_rt_seqlock::Generation;
use tutti_units::Samples;

/// The plans whose events a delayed event wire delivers: those of generation `since` and later, up
/// to `until` once the wire is draining.
///
/// A bound that is `None` is open: a wire of a graph whose plans carry no generations delivers every
/// event, as [`ALL`](Self::ALL) does. Generations wrap; a range compares by
/// [`Generation::has_reached`], so it holds while it spans fewer than `2^31` plans.
///
/// The order of `GenerationRange` values is the order of their raw numbers. It keys maps and means nothing about
/// time.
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
    /// Every plan: the wire of a graph that never had another plan.
    pub const ALL: Self = Self {
        since: None,
        until: None,
    };

    /// The plans from `start` on: a connected wire that entered the plan of generation `start`.
    #[must_use]
    pub const fn starting_at(start: Generation) -> Self {
        Self {
            since: Some(start),
            until: None,
        }
    }

    /// The first plan the wire delivers the events of, or `None` for every plan before the end.
    #[must_use]
    pub const fn start(self) -> Option<Generation> {
        self.since
    }

    /// The last plan the wire delivers the events of: `None` while it is connected.
    #[must_use]
    pub const fn end(self) -> Option<Generation> {
        self.until
    }

    /// Whether the wire delivers an event a plan of `generation` fed into its line.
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

/// An event wire the graph no longer has whose events may still be on its line or inside the nodes
/// after it.
///
/// It delivers, `length` frames late, the events sent over it while it was connected, and its sink
/// counts `rate` for it. The graph drops it once its last event has left the graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DrainingWire {
    source: Port<EventSource>,
    sink: Port<EventSink>,
    length: Samples,
    rate: Rate,
    generations: GenerationRange,
}

impl DrainingWire {
    /// The wire from `from` to `to`, `length` frames long, whose sink received at most `rate` events
    /// in a window over it, and which entered the plan of generation `since` (`None`: every plan
    /// before) and was last in the plan of generation `until`.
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

    /// The source the wire started at.
    #[must_use]
    pub const fn source(&self) -> Port<EventSource> {
        self.source
    }

    /// The sink the wire ends at.
    #[must_use]
    pub const fn sink(&self) -> Port<EventSink> {
        self.sink
    }

    /// How late it delivers, in frames: 0 for a wire with no line, which delivers nothing more.
    #[must_use]
    pub const fn length(&self) -> Samples {
        self.length
    }

    /// The most events its sink received over it in a window.
    #[must_use]
    pub const fn rate(&self) -> Rate {
        self.rate
    }

    /// The plans whose events it delivers.
    #[must_use]
    pub const fn generations(&self) -> GenerationRange {
        self.generations
    }
}

/// What the plans before a compile leave in the graph: the generation each connected event wire
/// entered at, and the draining wires.
///
/// The compiler's `compile` and [`Plan::verify`](crate::Plan::verify) take it.
/// A graph that never had another plan has none: [`Lifetimes::new`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Lifetimes {
    since: BTreeMap<(Port<EventSource>, Port<EventSink>), Generation>,
    draining: Vec<DrainingWire>,
}

impl Lifetimes {
    /// No generation and no draining wire.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            since: BTreeMap::new(),
            draining: Vec::new(),
        }
    }

    /// Records that the connected wire from `from` to `to` entered the plan of generation `since`.
    pub fn record_connection<S: Into<EventSource>, K: Into<EventSink>>(
        &mut self,
        from: Port<S>,
        to: Port<K>,
        since: Generation,
    ) {
        self.since.insert((from.to_end(), to.to_end()), since);
    }

    /// The plans whose events the connected wire from `from` to `to` delivers.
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

    /// Adds a draining wire.
    pub fn add_draining(&mut self, wire: DrainingWire) {
        self.draining.push(wire);
    }

    /// Every draining wire, in the order they were added.
    pub fn draining(&self) -> impl ExactSizeIterator<Item = &DrainingWire> + '_ {
        self.draining.iter()
    }

    /// The draining wires into `port`.
    pub fn draining_into<K: Into<EventSink>>(
        &self,
        port: Port<K>,
    ) -> impl Iterator<Item = &DrainingWire> + '_ {
        let port = port.to_end();
        self.draining.iter().filter(move |wire| wire.sink == port)
    }

    /// The draining wires from `port`.
    pub fn draining_from<S: Into<EventSource>>(
        &self,
        port: Port<S>,
    ) -> impl Iterator<Item = &DrainingWire> + '_ {
        let port = port.to_end();
        self.draining.iter().filter(move |wire| wire.source == port)
    }
}
