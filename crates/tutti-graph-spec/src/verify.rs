//! The verifier: the checks [`Plan::verify`](crate::Plan::verify) makes, in order.

mod derive;
mod error;
mod order;
mod storage;
mod well_formed;
mod wiring;

use crate::plan::{CrossPlanDeclaration, Draft, ValueLayout, VerifiedFacts};
use crate::program::{Input, PortValues, ValueId, ValueSizes};
use crate::signal::{AudioLineSource, AudioSignal, EventSignal, SignalKind};
use crate::taskgraph::OperationId;
use crate::topology::Topology;
use crate::topology::ends::{self, End};
use crate::wire::{NodeKey, Port};
use derive::{GraphFacts, SignalDelays};
use std::collections::BTreeMap;
use tutti_buffers::ChannelCount;
use tutti_graph_node::{AudioSink, AudioSource, EventSink, EventSource, FixedRate, PortKind, Rate};

pub use error::{AnyLineSource, AnyValueId, Reading, VerifyError};

use crate::lifetime::{DrainingWire, GenerationRange, Lifetimes};

/// Runs every check on `draft`, and returns what was derived from `graph` on the way.
pub(crate) fn check(
    topology: &Topology,
    lifetimes: &Lifetimes,
    draft: &Draft,
) -> Result<VerifiedFacts, VerifyError> {
    let derived = GraphFacts::new(topology, lifetimes);
    let dataflow = well_formed::check(topology, draft, &derived)?;
    let reach = order::check(topology, draft, &derived, &dataflow)?;
    storage::check(draft, &dataflow, &reach)?;
    wiring::check_delays(&derived, &dataflow)?;
    wiring::check(topology, draft, &derived, &dataflow)?;
    Ok(VerifiedFacts {
        silence_width: silence_width(topology, draft),
        alignment: derived.alignment(),
        arrivals: derived.arrivals(),
        event_rates: group_by_node(derived.source_rates()),
        final_calls: final_calls(topology),
        cross_plan_declarations: cross_plan_declarations(topology),
        audio_lines: derived.audio.lines,
        event_lines: derived.events.lines,
    })
}

/// The releases of each node of `topology` that asks for a final call.
fn final_calls(topology: &Topology) -> BTreeMap<NodeKey, FixedRate> {
    topology
        .topological_order()
        .iter()
        .filter_map(|&node| Some((node, topology.declaration(node)?.final_call()?)))
        .collect()
}

/// What each node of `topology` declared about its life across plans.
fn cross_plan_declarations(topology: &Topology) -> BTreeMap<NodeKey, CrossPlanDeclaration> {
    topology
        .topological_order()
        .iter()
        .filter_map(|&node| {
            let declaration = topology.declaration(node)?;
            let declared = CrossPlanDeclaration {
                continuity: declaration.continuity(),
                has_adoption_call: declaration.has_adoption_call(),
            };
            let declares_nothing = declared.continuity.is_none() && !declared.has_adoption_call;
            (!declares_nothing).then_some((node, declared))
        })
        .collect()
}

/// `rates` grouped by node, each node's sources in port order.
fn group_by_node(
    rates: &BTreeMap<Port<EventSource>, Rate>,
) -> BTreeMap<NodeKey, Vec<(EventSource, Rate)>> {
    let mut grouped: BTreeMap<NodeKey, Vec<(EventSource, Rate)>> = BTreeMap::new();
    for (port, &rate) in rates {
        grouped
            .entry(port.node)
            .or_default()
            .push((port.index, rate));
    }
    grouped
}

/// The widest of the audio sinks with no wire, the outputs and the audio values: a silent value is
/// read through the silence buffer too.
fn silence_width(topology: &Topology, draft: &Draft) -> ChannelCount {
    let mut widest = draft
        .program
        .audio
        .iter()
        .map(ChannelCount::count)
        .max()
        .unwrap_or(0);
    for (node, declaration) in topology.nodes().chain(topology.outputs()) {
        for (sink, map) in ends::audio_sinks(declaration) {
            let unwired = topology
                .audio_sources(Port::new(node, sink))
                .next()
                .is_none();
            if unwired || topology.is_output(node) {
                widest = widest.max(map.channels().count());
            }
        }
    }
    ChannelCount::clamped(widest)
}

/// A delay of the draft, keyed by its line, its length and the events it delivers.
#[derive(Clone, Copy)]
struct DelayRecord<K: SignalKind> {
    operation_id: OperationId,
    output: ValueId<K>,
}

/// What tells two delays apart: their line, their length and the events they deliver.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct DelayKey<K: SignalKind> {
    line: K::LineSource,
    length: usize,
    generations: K::Generations,
}

type Delays<K> = BTreeMap<DelayKey<K>, DelayRecord<K>>;

/// The writer and readers of every value of one signal.
struct ValueAccess<K> {
    writer: Vec<OperationId>,
    readers: Vec<Vec<OperationId>>,
    signal: core::marker::PhantomData<fn() -> K>,
}

impl<K: SignalKind> ValueAccess<K> {
    fn writer_of(&self, value: ValueId<K>) -> OperationId {
        self.writer[value.get() as usize]
    }

    fn readers_of(&self, value: ValueId<K>) -> &[OperationId] {
        &self.readers[value.get() as usize]
    }
}

/// What the well-formedness check found of one signal's values and operations.
struct SignalFacts<K: SignalKind> {
    access: ValueAccess<K>,
    delays: Delays<K>,
    sums: BTreeMap<K::Sink, OperationId>,
    copies: BTreeMap<ValueId<K>, OperationId>,
}

/// What the well-formedness check found, for the later checks to read.
struct Dataflow {
    audio: SignalFacts<AudioSignal>,
    events: SignalFacts<EventSignal>,
    call_operations: BTreeMap<NodeKey, OperationId>,
    output_values: Vec<ValueId<AudioSignal>>,
}

/// What the checks read differently for the two signals.
trait SignalChecks: SignalKind<Sink = Port<Self::SinkEnd>> {
    /// A source port of a node of this signal.
    type SourceEnd: End + Ord;
    /// A sink port of a node of this signal.
    type SinkEnd: End + Ord;

    fn sizes(draft: &Draft) -> &ValueSizes<Self>;
    fn arena(draft: &Draft) -> &ValueLayout<Self>;
    fn facts(dataflow: &Dataflow) -> &SignalFacts<Self>;
    /// The delays the graph needs of this signal and the lines they read.
    fn delay_needs(derived: &GraphFacts) -> &SignalDelays<Self>;
    /// The size, in units, of the value of the delay `key`: an audio delay is as wide as its line;
    /// an event delay as large as its wire's rate, the source's for a connected wire and its own
    /// for a draining one, since it delivers only that wire's events.
    fn delay_size(derived: &GraphFacts, key: DelayKey<Self>) -> u64;
    /// What a wire from `from` to `to` delivers.
    fn wire_generations(
        derived: &GraphFacts,
        from: Port<Self::SourceEnd>,
        to: Port<Self::SinkEnd>,
    ) -> Self::Generations;
    /// The delays of the draining wires into `sink` that deliver events, in the order the lifetimes
    /// list them: after its wires, the sink reads these.
    fn draining_delays(
        topology: &Topology,
        derived: &GraphFacts,
        sink: Port<Self::SinkEnd>,
    ) -> Vec<DelayKey<Self>>;
    fn any_line_source(source: Self::LineSource) -> AnyLineSource;
    /// The line of a wire from `source`.
    fn line_of_source(source: Port<Self::SourceEnd>) -> Self::LineSource;
    /// The wire from `from` to `to`.
    fn wire_between(from: Port<Self::SourceEnd>, to: Port<Self::SinkEnd>) -> crate::wire::Wire;
    /// The sources wired to `sink`, in source order.
    fn sources(topology: &Topology, sink: Port<Self::SinkEnd>) -> Vec<Port<Self::SourceEnd>>;
    /// The sinks of a node.
    fn sinks(
        declaration: &tutti_graph_node::Declaration,
    ) -> impl Iterator<Item = Self::SinkEnd> + '_;
    /// The silence the sink `sink` of a node reads with no wire.
    fn silence(declaration: &tutti_graph_node::Declaration, sink: Self::SinkEnd) -> Self::Silence;

    /// The size of `value` in units, or 0 for a value the program does not have.
    fn value_size(draft: &Draft, value: ValueId<Self>) -> u64 {
        Self::sizes(draft).get(value).map_or(0, Self::units)
    }

    /// The size of what `input` reads, in units.
    fn input_size(draft: &Draft, input: Input<Self>) -> u64 {
        match input {
            Input::Value(value) => Self::value_size(draft, value),
            Input::Silence(silence) => Self::silence_units(silence),
        }
    }

    fn reading(input: Input<Self>) -> Reading {
        match input {
            Input::Value(value) => Reading::Value(AnyValueId::from(value)),
            Input::Silence(silence) => Reading::Silence(Self::silence_units(silence)),
        }
    }
}

impl SignalChecks for AudioSignal {
    type SourceEnd = AudioSource;
    type SinkEnd = AudioSink;

    fn sizes(draft: &Draft) -> &ValueSizes<Self> {
        &draft.program.audio
    }
    fn arena(draft: &Draft) -> &ValueLayout<Self> {
        &draft.storage.audio
    }
    fn facts(dataflow: &Dataflow) -> &SignalFacts<Self> {
        &dataflow.audio
    }
    fn delay_needs(derived: &GraphFacts) -> &SignalDelays<Self> {
        &derived.audio
    }
    fn delay_size(derived: &GraphFacts, key: DelayKey<Self>) -> u64 {
        derived
            .audio
            .lines
            .get(key.line)
            .map_or(0, |line| Self::units(line.size))
    }
    fn wire_generations(_: &GraphFacts, _: Port<AudioSource>, _: Port<AudioSink>) {}
    fn draining_delays(_: &Topology, _: &GraphFacts, _: Port<AudioSink>) -> Vec<DelayKey<Self>> {
        Vec::new()
    }
    fn any_line_source(source: AudioLineSource) -> AnyLineSource {
        AnyLineSource::Audio(source)
    }
    fn line_of_source(source: Port<AudioSource>) -> AudioLineSource {
        AudioLineSource::Source(source)
    }
    fn wire_between(from: Port<AudioSource>, to: Port<AudioSink>) -> crate::wire::Wire {
        crate::wire::Wire::Audio { from, to }
    }
    fn sources(topology: &Topology, sink: Port<AudioSink>) -> Vec<Port<AudioSource>> {
        topology.audio_sources(sink).collect()
    }
    fn sinks(declaration: &tutti_graph_node::Declaration) -> impl Iterator<Item = AudioSink> + '_ {
        ends::audio_sinks(declaration).map(|(sink, _)| sink)
    }
    fn silence(declaration: &tutti_graph_node::Declaration, sink: AudioSink) -> ChannelCount {
        ends::audio_sink_map(declaration, sink).map_or(ChannelCount::EMPTY, |map| map.channels())
    }
}

impl SignalChecks for EventSignal {
    type SourceEnd = EventSource;
    type SinkEnd = EventSink;

    fn sizes(draft: &Draft) -> &ValueSizes<Self> {
        &draft.program.events
    }
    fn arena(draft: &Draft) -> &ValueLayout<Self> {
        &draft.storage.events
    }
    fn facts(dataflow: &Dataflow) -> &SignalFacts<Self> {
        &dataflow.events
    }
    fn delay_needs(derived: &GraphFacts) -> &SignalDelays<Self> {
        &derived.events
    }
    fn delay_size(
        derived: &GraphFacts,
        DelayKey {
            line,
            length,
            generations,
        }: DelayKey<Self>,
    ) -> u64 {
        let rate = if generations.end().is_none() {
            derived.source_rate(line)
        } else {
            derived
                .lifetimes
                .draining_from(line)
                .filter(|wire| wire.length().get() == length && wire.generations() == generations)
                .map(DrainingWire::rate)
                .fold(tutti_graph_node::Rate::ZERO, tutti_graph_node::Rate::max)
        };
        Self::units(rate)
    }
    fn wire_generations(
        derived: &GraphFacts,
        from: Port<EventSource>,
        to: Port<EventSink>,
    ) -> GenerationRange {
        derived.lifetimes.generations(from, to)
    }
    fn draining_delays(
        topology: &Topology,
        derived: &GraphFacts,
        sink: Port<EventSink>,
    ) -> Vec<DelayKey<Self>> {
        derive::delivering_wires(topology, &derived.lifetimes)
            .filter(|wire| wire.sink() == sink)
            .map(|wire| DelayKey {
                line: wire.source(),
                length: wire.length().get(),
                generations: wire.generations(),
            })
            .collect()
    }
    fn any_line_source(source: Port<EventSource>) -> AnyLineSource {
        AnyLineSource::Event(source)
    }
    fn line_of_source(source: Port<EventSource>) -> Port<EventSource> {
        source
    }
    fn wire_between(from: Port<EventSource>, to: Port<EventSink>) -> crate::wire::Wire {
        crate::wire::Wire::Event { from, to }
    }
    fn sources(topology: &Topology, sink: Port<EventSink>) -> Vec<Port<EventSource>> {
        topology.event_sources(sink).collect()
    }
    fn sinks(declaration: &tutti_graph_node::Declaration) -> impl Iterator<Item = EventSink> + '_ {
        ends::event_sinks(declaration)
    }
    fn silence(_: &tutti_graph_node::Declaration, _: EventSink) {}
}

/// Whether a port of `kind` is in place.
const fn is_in_place(kind: PortKind) -> bool {
    matches!(kind, PortKind::AudioInPlace | PortKind::EventInPlace)
}

/// The value the source `end` of a node call writes.
fn source_value<K: SignalKind>(ports: &PortValues<K>, end: impl End) -> Option<ValueId<K>> {
    let (kind, position) = end.port();
    if is_in_place(kind) {
        ports.in_place.get(position).map(|port| port.output)
    } else {
        ports.outputs.get(position).copied()
    }
}

/// What the sink `end` of a node call reads.
fn sink_input<K: SignalKind>(ports: &PortValues<K>, end: impl End) -> Option<Input<K>> {
    let (kind, position) = end.port();
    if is_in_place(kind) {
        ports
            .in_place
            .get(position)
            .map(|port| Input::Value(port.input))
    } else {
        ports.inputs.get(position).copied()
    }
}
