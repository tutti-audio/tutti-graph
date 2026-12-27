//! A [`Draft`], what a compiler makes of a graph, and a [`Plan`], a draft that passed the checks.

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
use tutti_graph_node::{Alignment, Arrival, Continuity, EventSource, FixedRate, Rate};
use tutti_units::Samples;

/// Where the values of one signal are stored: one block of memory and each value's offset in it.
///
/// The block is called an *arena*. Offsets and length are counted in *units*: planes of the largest
/// block for audio, event slots for events. A value of size `s` at offset `o` takes units
/// `o..o + s`.
///
/// Two values may share units if no block uses both at once. [`Plan::verify`] checks that.
///
/// The counts are `u32` on every target, so a 32-bit and a 64-bit machine make the same plan.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct ValueLayout<K: SignalKind> {
    /// The length of the arena, in units.
    pub len: u32,
    /// The offset of each value, by value number.
    pub offsets: Box<[u32]>,
    signal: PhantomData<fn() -> K>,
}

impl<K: SignalKind> ValueLayout<K> {
    /// Creates an arena of `len` units. The first offset is value 0's.
    ///
    /// See [`Plan::verify`] for an example.
    #[must_use]
    pub fn new(len: u32, offsets: impl IntoIterator<Item = u32>) -> Self {
        Self {
            len,
            offsets: offsets.into_iter().collect(),
            signal: PhantomData,
        }
    }
}

/// The arenas of a draft, one for audio and one for events.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Storage {
    /// The audio arena.
    pub audio: ValueLayout<AudioSignal>,
    /// The event arena.
    pub events: ValueLayout<EventSignal>,
}

impl Storage {
    /// Creates the storage from its two arenas. See [`Plan::verify`] for an example.
    #[must_use]
    pub const fn new(audio: ValueLayout<AudioSignal>, events: ValueLayout<EventSignal>) -> Self {
        Self { audio, events }
    }
}

/// What a compiler makes of a [`Topology`]: a program, its tasks and its storage, not yet checked.
///
/// It holds only what a compiler chooses. What follows from the graph, such as the delay lines, is
/// worked out by [`Plan::verify`] and kept in the [`Plan`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Draft {
    /// The values, and what the outputs read.
    pub program: Program,
    /// The operations, grouped into tasks, and the order between tasks.
    pub tasks: TaskGraph,
    /// Where each value is stored.
    pub storage: Storage,
}

impl Draft {
    /// Creates a draft from its parts. See [`Plan::verify`] for an example.
    #[must_use]
    pub const fn new(program: Program, tasks: TaskGraph, storage: Storage) -> Self {
        Self {
            program,
            tasks,
            storage,
        }
    }
}

/// A [`Draft`] that [`Plan::verify`] accepted for one [`Topology`], with what it worked out.
///
/// `verify` is the only way to make one. So a renderer that takes a `Plan` runs only drafts that
/// compute what the wires say, in an order that gives the same result on any number of threads.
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
    /// What else each node declared for the renderer, of those that declared any.
    pub(crate) traits: BTreeMap<NodeKey, Traits>,
}

/// What a node declared about its life across plans.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Traits {
    pub(crate) continuity: Option<Continuity>,
    pub(crate) fade_out: Option<Samples>,
    pub(crate) adoption_call: bool,
}

impl Plan {
    /// Checks `draft` against `graph`, and makes a `Plan` of it.
    ///
    /// `lifetimes` says which event wires are older than this compile; a new graph passes
    /// [`Lifetimes::new`]. A compiler calls this on what it made, so a fault in the compiler is
    /// found before it reaches the audio thread.
    ///
    /// # The checks
    ///
    /// They run in this order, and the first that fails is the error.
    ///
    /// 1. The draft is well formed. Every id is in range, every value has one writer and fits its
    ///    arena, every node is called once, and every size agrees with the declarations and rates.
    /// 2. Every read follows its write, on any number of threads. Every delay follows what feeds
    ///    its line. The input of an in-place port is read by nothing after the call.
    /// 3. Values that share memory are never in use at once.
    /// 4. A delay is at every wire and output that needs one, of the right length, and nowhere
    ///    else. A draining wire with a length has one too, for the plans it was in.
    /// 5. Every port and output reads what its wires give: silence, the source, its delay, or the
    ///    sum of them in source order, then the delays of its draining wires. Every sum and copy is
    ///    read by some port.
    ///
    /// The verifier works out the timing, the rates and the delay lines from the graph itself. It
    /// shares no code with a compiler.
    ///
    /// # Errors
    ///
    /// Returns the [`VerifyError`] of the first check that fails.
    ///
    /// # Examples
    ///
    /// A stereo source wired to an output, compiled by hand:
    ///
    /// ```
    /// use tutti_buffers::{ChannelCount, ChannelMap};
    /// use tutti_graph_node::Declaration;
    /// use tutti_graph_spec::{
    ///     Draft, GraphOutput, Input, Lifetimes, NodeCall, NodeKey, Operation, Plan, Port, PortValues,
    ///     Priority, Program, Storage, Task, TaskGraph, Topology, ValueId, ValueLayout, ValueSizes, Wire,
    /// };
    ///
    /// let mut graph = Topology::new();
    /// let mut declaration = Declaration::new();
    /// let from = declaration.audio_output(ChannelMap::STEREO);
    /// graph.add_node(NodeKey::new(1), declaration)?;
    /// let to = graph.add_output(NodeKey::new(2), ChannelMap::STEREO)?;
    /// graph.connect(Wire::audio(Port::new(NodeKey::new(1), from), to))?;
    ///
    /// // One task calls the source, which writes value 0.
    /// let call = NodeCall::new(
    ///     NodeKey::new(1),
    ///     PortValues::new([], [ValueId::new(0)], []),
    ///     PortValues::new([], [], []),
    /// );
    /// let tasks = TaskGraph::build(|tasks| {
    ///     let task = Task::new(NodeKey::new(1), [Operation::Call(call)]);
    ///     tasks.push(task, Priority::new(0), []);
    /// });
    /// // The output reads value 0, which is two planes at the start of the audio arena.
    /// let program = Program::new(
    ///     ValueSizes::new([ChannelCount::STEREO]),
    ///     ValueSizes::new([]),
    ///     [GraphOutput { node: NodeKey::new(2), value: Input::Value(ValueId::new(0)) }],
    /// );
    /// let storage = Storage::new(ValueLayout::new(2, [0]), ValueLayout::new(0, []));
    ///
    /// let draft = Draft::new(program, tasks, storage);
    /// let plan = Plan::verify(&graph, &Lifetimes::new(), draft)?;
    /// assert_eq!(plan.silence_width(), ChannelCount::STEREO);
    /// assert_eq!(plan.alignment().get().get(), 0);
    /// assert_eq!(plan.arrival(NodeKey::new(2)).map(|a| a.get().get()), Some(0));
    /// assert_eq!(plan.event_rates(NodeKey::new(1)).count(), 0);
    /// assert_eq!(plan.final_call(NodeKey::new(1)), None);
    /// assert!(plan.audio_lines().is_empty());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn verify(
        topology: &Topology,
        lifetimes: &Lifetimes,
        draft: Draft,
    ) -> Result<Self, VerifyError> {
        let derived = verify::check(topology, lifetimes, &draft)?;
        Ok(Self { draft, derived })
    }

    /// Returns the draft.
    #[must_use]
    pub const fn draft(&self) -> &Draft {
        &self.draft
    }

    /// Returns the width of the shared silence buffer, in channels.
    ///
    /// A port with no wire and a copy of silence read it, and nothing writes it. It is the widest
    /// of the audio inputs with no wire, the outputs and the audio values.
    #[must_use]
    pub const fn silence_width(&self) -> ChannelCount {
        self.derived.silence_width
    }

    /// Returns when the outputs line up: the largest arrival at an output.
    #[must_use]
    pub const fn alignment(&self) -> Alignment {
        self.derived.alignment
    }

    /// Returns the arrival of a node or output, or `None` if the graph has no such key.
    ///
    /// See [`verify`](Self::verify) for an example, and
    /// [`Topology::timing`](crate::Topology::timing) for what an arrival is.
    #[must_use]
    pub fn arrival(&self, node: NodeKey) -> Option<Arrival> {
        self.derived.arrivals.get(&node).copied()
    }

    /// Returns the rate of an event source, or `None` if the graph has no such port.
    ///
    /// It is the most events of the port in any span of one largest block, releases included. A
    /// renderer checks each push against it, less the releases outside the node's
    /// [final call](Self::final_call). See [`Topology::event_rates`](crate::Topology::event_rates)
    /// for an example.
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

    /// Returns the rate of every event source of a node: event outputs first, then in-place ports.
    ///
    /// See [`verify`](Self::verify) for an example.
    pub fn event_rates(&self, node: NodeKey) -> impl Iterator<Item = (EventSource, Rate)> + '_ {
        self.derived
            .event_rates
            .get(&node)
            .into_iter()
            .flatten()
            .copied()
    }

    /// Returns the releases of a node's final call, or `None` if it asked for none.
    ///
    /// See [`Declaration::final_call`](tutti_graph_node::Declaration::final_call).
    ///
    /// See [`verify`](Self::verify) for an example.
    #[must_use]
    pub fn final_call(&self, node: NodeKey) -> Option<FixedRate> {
        self.derived.final_calls.get(&node).copied()
    }

    /// Returns the [`Continuity`] a node declared.
    ///
    /// See [`verify`](Self::verify) for an example.
    #[must_use]
    pub fn continuity(&self, node: NodeKey) -> Option<Continuity> {
        self.derived.traits.get(&node)?.continuity
    }

    /// Returns how long a node's audio fades out when it is removed, or `None` if it is cut.
    ///
    /// See [`Declaration::set_fade_out`](tutti_graph_node::Declaration::set_fade_out) and
    /// [`verify`](Self::verify) for an example.
    #[must_use]
    pub fn fade_out(&self, node: NodeKey) -> Option<Samples> {
        self.derived.traits.get(&node)?.fade_out
    }

    /// Returns whether a node asked to be told when the renderer takes a plan.
    ///
    /// See [`Declaration::set_adoption_call`](tutti_graph_node::Declaration::set_adoption_call)
    /// and [`verify`](Self::verify) for an example.
    #[must_use]
    pub fn has_adoption_call(&self, node: NodeKey) -> bool {
        self.derived
            .traits
            .get(&node)
            .is_some_and(|traits| traits.adoption_call)
    }

    /// Returns the audio delay lines: one for each source a delay reads, as long as its longest
    /// read.
    #[must_use]
    pub const fn audio_lines(&self) -> &DelayLines<AudioSignal> {
        &self.derived.audio_lines
    }

    /// Returns the event delay lines: one for each source a delay reads, as long as its longest
    /// read.
    #[must_use]
    pub const fn event_lines(&self) -> &DelayLines<EventSignal> {
        &self.derived.event_lines
    }
}
