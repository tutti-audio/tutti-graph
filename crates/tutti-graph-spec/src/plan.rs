//! A [`Draft`], what a compiler makes of a graph, and a [`Plan`], a draft the verifier accepted.

use crate::lifetime::Lifetimes;
use crate::program::{DelayLines, Program};
use crate::signal::{AudioSignal, EventSignal, SignalKind};
use crate::taskgraph::TaskGraph;
use crate::topology::Topology;
use crate::verify::{self, VerifyError};
use crate::wire::{NodeKey, Port};
use core::marker::PhantomData;
use std::collections::BTreeMap;
use tutti_buffers::ChannelCount;
use tutti_graph_node::{Alignment, Arrival, EventSource, FixedRate, Rate};

/// Where the values of one signal live: one arena and the offset of each value in it.
///
/// Offsets and the length count units of the signal: planes of the largest block for audio, event
/// slots for events. A value of size `s` at offset `o` takes the units `o..o + s`. Two values may
/// share units when no block has both live at once; the verifier checks that they never are.
///
/// The counts are `u32` on every target, so a graph compiles to the same plan on a 32-bit and a 64-bit
/// machine.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct ValueLayout<K: SignalKind> {
    /// The length of the arena, in units.
    pub len: u32,
    /// The offset of each value, by value position.
    pub offsets: Box<[u32]>,
    signal: PhantomData<fn() -> K>,
}

impl<K: SignalKind> ValueLayout<K> {
    /// An arena of `len` units with these offsets, the first being value 0's.
    #[must_use]
    pub fn new(len: u32, offsets: impl IntoIterator<Item = u32>) -> Self {
        Self {
            len,
            offsets: offsets.into_iter().collect(),
            signal: PhantomData,
        }
    }
}

/// The arenas of a draft, one per signal.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Storage {
    /// The audio arena.
    pub audio: ValueLayout<AudioSignal>,
    /// The event arena.
    pub events: ValueLayout<EventSignal>,
}

impl Storage {
    /// The storage of these two arenas.
    #[must_use]
    pub const fn new(audio: ValueLayout<AudioSignal>, events: ValueLayout<EventSignal>) -> Self {
        Self { audio, events }
    }
}

/// What a compiler makes of a [`Topology`]: the program, its task graph and its storage. Unchecked.
///
/// A draft states only what a compiler chooses. What follows from the graph (the arrivals, the
/// alignment, the delay lines and the width of the silence buffer) is not in it: the verifier derives
/// it, and a [`Plan`] holds it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Draft {
    /// The values and what the outputs read.
    pub program: Program,
    /// The operations, in tasks, and their order.
    pub tasks: TaskGraph,
    /// Where each value lives.
    pub storage: Storage,
}

impl Draft {
    /// A draft of these parts.
    #[must_use]
    pub const fn new(program: Program, tasks: TaskGraph, storage: Storage) -> Self {
        Self {
            program,
            tasks,
            storage,
        }
    }
}

/// A [`Draft`] that [`Plan::verify`] accepted for one [`Topology`], with what the verifier derived.
///
/// `verify` is the only way to make a `Plan`, so a renderer that takes a `Plan` runs only drafts that
/// compute what the graph's wires say, in an order every thread count agrees on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    draft: Draft,
    derived: VerifiedFacts,
}

/// What the verifier derived from the graph while it checked a draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VerifiedFacts {
    pub(crate) silence_width: ChannelCount,
    pub(crate) alignment: Alignment,
    pub(crate) arrivals: BTreeMap<NodeKey, Arrival>,
    pub(crate) audio_lines: DelayLines<AudioSignal>,
    pub(crate) event_lines: DelayLines<EventSignal>,
    /// The rate of each event source, grouped by node, each node's in port order.
    pub(crate) event_rates: BTreeMap<NodeKey, Vec<(EventSource, Rate)>>,
    /// The releases of each node with a final call.
    pub(crate) final_calls: BTreeMap<NodeKey, FixedRate>,
}

impl Plan {
    /// Checks `draft` against `graph` with the wires `lifetimes` states, and makes a `Plan` of it.
    ///
    /// The checks run in this order, and the first that fails is the error:
    ///
    /// 1. the draft is well formed: every id is in range, every value has one writer and lies inside
    ///    its arena, every node has one `NodeCall`, and every port, value and delay agrees with the
    ///    declarations and the event rates;
    /// 2. every read follows its write, every delay follows what feeds its line, and the input of an
    ///    in-place port is read by nothing after it;
    /// 3. values that share units of an arena are never live at once;
    /// 4. a delay is at every wire and output whose slack is positive, of that length, and nowhere
    ///    else;
    /// 5. every port and output reads the value its wires name: the source, its delay, or the sum
    ///    of them in source order; every sum and copy is one some port reads.
    ///
    /// The verifier derives the timing, the rates and the lines from the graph by its own walk and
    /// shares no code with a compiler.
    ///
    /// # Errors
    ///
    /// The [`VerifyError`] of the first check that fails.
    pub fn verify(
        topology: &Topology,
        lifetimes: &Lifetimes,
        draft: Draft,
    ) -> Result<Self, VerifyError> {
        let derived = verify::check(topology, lifetimes, &draft)?;
        Ok(Self { draft, derived })
    }

    /// The draft.
    #[must_use]
    pub const fn draft(&self) -> &Draft {
        &self.draft
    }

    /// The width of the silence buffer: the widest audio sink with no wire, output, and audio value.
    ///
    /// A port with no wire, an output and a copy of silence read it; it is never written.
    #[must_use]
    pub const fn silence_width(&self) -> ChannelCount {
        self.derived.silence_width
    }

    /// When the outputs line up: the largest arrival of an output.
    #[must_use]
    pub const fn alignment(&self) -> Alignment {
        self.derived.alignment
    }

    /// The arrival of `node`, or `None` if the graph has no such node or output.
    #[must_use]
    pub fn arrival(&self, node: NodeKey) -> Option<Arrival> {
        self.derived.arrivals.get(&node).copied()
    }

    /// The rate of the event source `port`: the most events of it in any window, which every value
    /// of it is sized from. The renderer checks each push against it, less the releases of the
    /// node's [final call](Self::final_call) outside that call. `None` if the graph has no such
    /// port.
    #[must_use]
    pub fn event_rate<P: Into<EventSource>>(&self, port: Port<P>) -> Option<Rate> {
        let port = port.to_end();
        self.derived
            .event_rates
            .get(&port.node)?
            .iter()
            .find(|(source, _)| *source == port.index)
            .map(|&(_, rate)| rate)
    }

    /// The rate of every event source of `node`, in port order: its event outputs by position, then
    /// its in-place event ports by position.
    pub fn event_rates(&self, node: NodeKey) -> impl Iterator<Item = (EventSource, Rate)> + '_ {
        self.derived
            .event_rates
            .get(&node)
            .into_iter()
            .flatten()
            .copied()
    }

    /// The releases of the final call of `node`
    /// ([`Declaration::final_call`](tutti_graph_node::Declaration::final_call)), or `None` if the
    /// node asked for none or the graph has no such node.
    #[must_use]
    pub fn final_call(&self, node: NodeKey) -> Option<FixedRate> {
        self.derived.final_calls.get(&node).copied()
    }

    /// The audio delay lines: one for each source a delay reads, as long as its longest read.
    #[must_use]
    pub const fn audio_lines(&self) -> &DelayLines<AudioSignal> {
        &self.derived.audio_lines
    }

    /// The event delay lines: one for each source a delay reads, as long as its longest read.
    #[must_use]
    pub const fn event_lines(&self) -> &DelayLines<EventSignal> {
        &self.derived.event_lines
    }
}
