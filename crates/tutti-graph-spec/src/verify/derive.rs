//! What the verifier derives from the graph by its own walk: arrivals, rates, the delays the timing
//! needs and the lines they read.

use crate::program::{DelayLine, DelayLines};
use crate::rates::RateFloors;
use crate::signal::{AudioLineSource, AudioSignal, EventSignal};
use crate::timing::{length, through};
use crate::topology::Topology;
use crate::topology::ends;
use crate::wire::{NodeKey, Port, Wire};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use tutti_buffers::ChannelCount;
use tutti_graph_node::{Alignment, Arrival, AudioInput, EventSink, EventSource, Rate};
use tutti_units::{Latency, Samples};

/// The timing and rates of a graph, derived by a first-in first-out walk over its wires.
pub(super) struct Derived {
    latency: BTreeMap<NodeKey, Latency>,
    arrival: BTreeMap<NodeKey, u64>,
    alignment: u64,
    source_rates: BTreeMap<Port<EventSource>, Rate>,
    /// What each source's node may push: its rate without its own floor.
    pub(super) push_limits: BTreeMap<Port<EventSource>, Rate>,
    pub(super) audio_taps: BTreeSet<(AudioLineSource, usize)>,
    pub(super) event_taps: BTreeSet<(Port<EventSource>, usize)>,
    pub(super) audio_lines: DelayLines<AudioSignal>,
    pub(super) event_lines: DelayLines<EventSignal>,
}

impl Derived {
    pub(super) fn new(topology: &Topology, floors: &RateFloors) -> Self {
        let latency: BTreeMap<NodeKey, Latency> = topology
            .nodes()
            .chain(topology.outputs())
            .map(|(node, declaration)| (node, declaration.latency()))
            .collect();
        let mut waiting: BTreeMap<NodeKey, usize> = latency.keys().map(|&node| (node, 0)).collect();
        let mut targets: BTreeMap<NodeKey, Vec<NodeKey>> = BTreeMap::new();
        for wire in topology.wires() {
            let (source, target) = wire.endpoints();
            targets.entry(source).or_default().push(target);
            *waiting.entry(target).or_default() += 1;
        }
        let mut ready: VecDeque<NodeKey> = waiting
            .iter()
            .filter(|&(_, &count)| count == 0)
            .map(|(&node, _)| node)
            .collect();
        let mut arrival: BTreeMap<NodeKey, u64> = latency.keys().map(|&node| (node, 0)).collect();
        let mut source_rates = BTreeMap::new();
        let mut push_limits = BTreeMap::new();
        while let Some(node) = ready.pop_front() {
            add_source_rates(topology, floors, node, &mut source_rates, &mut push_limits);
            let after = through(arrival[&node], latency[&node]);
            for &target in targets.get(&node).into_iter().flatten() {
                let at = arrival.entry(target).or_default();
                *at = (*at).max(after);
                let count = waiting.entry(target).or_default();
                *count -= 1;
                if *count == 0 {
                    ready.push_back(target);
                }
            }
        }
        let alignment = topology
            .outputs()
            .map(|(output, _)| arrival[&output])
            .max()
            .unwrap_or(0);
        let mut derived = Self {
            latency,
            arrival,
            alignment,
            source_rates,
            push_limits,
            audio_taps: BTreeSet::new(),
            event_taps: BTreeSet::new(),
            audio_lines: DelayLines::new([]),
            event_lines: DelayLines::new([]),
        };
        derived.add_taps(topology);
        derived
    }

    /// The delays the timing needs, and the lines that hold them.
    fn add_taps(&mut self, topology: &Topology) {
        for wire in topology.wires() {
            let slack = self.wire_slack(wire);
            if slack == 0 {
                continue;
            }
            match wire {
                Wire::Audio { from, .. } => self
                    .audio_taps
                    .insert((AudioLineSource::Source(from), slack)),
                Wire::Event { from, .. } => self.event_taps.insert((from, slack)),
            };
        }
        for (output, _) in topology.outputs() {
            let slack = self.output_slack(output);
            if let (true, Some(line)) = (slack > 0, output_line(topology, output)) {
                self.audio_taps.insert((line, slack));
            }
        }
        let mut audio: BTreeMap<AudioLineSource, usize> = BTreeMap::new();
        for &(source, slack) in &self.audio_taps {
            let longest = audio.entry(source).or_default();
            *longest = (*longest).max(slack);
        }
        let mut events: BTreeMap<Port<EventSource>, usize> = BTreeMap::new();
        for &(source, slack) in &self.event_taps {
            let longest = events.entry(source).or_default();
            *longest = (*longest).max(slack);
        }
        self.audio_lines = DelayLines::new(audio.into_iter().map(|(source, longest)| DelayLine {
            source,
            length: Samples::new(longest),
            size: audio_line_width(topology, source),
        }));
        self.event_lines = DelayLines::new(events.into_iter().map(|(source, longest)| DelayLine {
            source,
            length: Samples::new(longest),
            size: self.source_rate(source),
        }));
    }

    /// The rate of the event source `port`; zero for a port the walk did not reach.
    pub(super) fn source_rate(&self, port: Port<EventSource>) -> Rate {
        self.source_rates.get(&port).copied().unwrap_or(Rate::ZERO)
    }

    /// The delay `wire` needs, in frames.
    pub(super) fn wire_slack(&self, wire: Wire) -> usize {
        let (source, target) = wire.endpoints();
        let after = through(self.arrival[&source], self.latency[&source]);
        length(self.arrival[&target].saturating_sub(after)).get()
    }

    /// The delay the output `output` needs, in frames.
    pub(super) fn output_slack(&self, output: NodeKey) -> usize {
        length(self.alignment.saturating_sub(self.arrival[&output])).get()
    }

    pub(super) fn alignment(&self) -> Alignment {
        Alignment::new(length(self.alignment))
    }

    pub(super) fn arrivals(&self) -> BTreeMap<NodeKey, Arrival> {
        self.arrival
            .iter()
            .map(|(&node, &frames)| (node, Arrival::new(length(frames))))
            .collect()
    }
}

/// Adds the rates and push limits of the event sources of `node`, whose predecessors are all
/// walked: a rate is the larger of the push limit and the source's floor.
fn add_source_rates(
    topology: &Topology,
    floors: &RateFloors,
    node: NodeKey,
    rates: &mut BTreeMap<Port<EventSource>, Rate>,
    push_limits: &mut BTreeMap<Port<EventSource>, Rate>,
) {
    let Some(declaration) = topology.declaration(node) else {
        return;
    };
    let sink_rate = |sink: EventSink| {
        topology
            .event_sources(Port::new(node, sink))
            .map(|source| rates.get(&source).copied().unwrap_or(Rate::ZERO))
            .fold(Rate::ZERO, Rate::saturating_add)
    };
    let made: Vec<(Port<EventSource>, Rate)> = ends::event_sources(declaration)
        .map(|source| {
            let limit = declaration
                .event_rate(source, sink_rate)
                .unwrap_or(Rate::ZERO);
            (Port::new(node, source), limit)
        })
        .collect();
    for (port, limit) in made {
        rates.insert(port, limit.max(floors.get(port)));
        push_limits.insert(port, limit);
    }
}

/// The input port of the output `output`.
pub(super) fn output_port(topology: &Topology, output: NodeKey) -> Port<AudioInput> {
    let declaration = topology
        .declaration(output)
        .expect("an output of the graph");
    let (input, _) = declaration
        .audio_inputs()
        .iter()
        .next()
        .expect("an output has one audio input port");
    Port::new(output, input)
}

/// The line a delay before the output `output` reads: its one source's, or the sum's when it has
/// several wires. `None` with no wire.
pub(super) fn output_line(topology: &Topology, output: NodeKey) -> Option<AudioLineSource> {
    let mut sources = topology.audio_sources(output_port(topology, output));
    let first = sources.next()?;
    Some(if sources.next().is_some() {
        AudioLineSource::Output(output)
    } else {
        AudioLineSource::Source(first)
    })
}

/// The channels of what feeds the audio line `source`.
fn audio_line_width(topology: &Topology, source: AudioLineSource) -> ChannelCount {
    match source {
        AudioLineSource::Source(port) => {
            let declaration = topology
                .declaration(port.node)
                .expect("a line of a node of the graph");
            ends::audio_source_map(declaration, port.index)
                .expect("a line of a port of the graph")
                .channels()
        }
        AudioLineSource::Output(output) => {
            let declaration = topology
                .declaration(output)
                .expect("a line of an output of the graph");
            let (_, map) = declaration
                .audio_inputs()
                .iter()
                .next()
                .expect("an output has one audio input port");
            map.channels()
        }
    }
}
