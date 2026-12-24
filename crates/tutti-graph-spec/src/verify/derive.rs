//! What the verifier derives from the graph by its own walk: arrivals, rates, the delays the timing
//! and the draining wires need and the lines they read.

use super::DelayKey;
use crate::lifetime::{DrainingWire, Lifetimes};
use crate::program::{DelayLine, DelayLines};
use crate::signal::{AudioLineSource, AudioSignal, EventSignal, SignalKind};
use crate::timing::arrival_after;
use crate::topology::Topology;
use crate::topology::ends;
use crate::wire::{NodeKey, Port, Wire};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use tutti_buffers::ChannelCount;
use tutti_graph_node::{Alignment, Arrival, AudioInput, EventSink, EventSource, Rate};
use tutti_units::{Latency, Samples};

/// The delays a graph needs of one signal and the lines they read.
pub(super) struct SignalDelays<K: SignalKind> {
    pub(super) needed: BTreeSet<DelayKey<K>>,
    pub(super) lines: DelayLines<K>,
}

impl<K: SignalKind> SignalDelays<K> {
    fn new() -> Self {
        Self {
            needed: BTreeSet::new(),
            lines: DelayLines::new([]),
        }
    }
}

/// The timing and rates of a graph, derived by a first-in first-out walk over its wires.
pub(super) struct GraphFacts {
    walk: Walk,
    alignment: u64,
    /// The generations of the wires and the draining wires.
    pub(super) lifetimes: Lifetimes,
    pub(super) audio: SignalDelays<AudioSignal>,
    pub(super) events: SignalDelays<EventSignal>,
}

/// What the walk over the wires finds: each node's latency and arrival, and the event source rates.
struct Walk {
    latency: BTreeMap<NodeKey, Latency>,
    arrival: BTreeMap<NodeKey, u64>,
    source_rates: BTreeMap<Port<EventSource>, Rate>,
}

impl Walk {
    /// Walks the nodes of `topology` first-in first-out, each after every node it has a wire from:
    /// a node arrives when its latest wire does, and its sources' rates follow those of its sinks.
    fn new(topology: &Topology, lifetimes: &Lifetimes) -> Self {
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
        while let Some(node) = ready.pop_front() {
            add_source_rates(topology, lifetimes, node, &mut source_rates);
            let after = arrival_after(arrival[&node], latency[&node]);
            for &target in targets.get(&node).into_iter().flatten() {
                let latest = arrival.entry(target).or_default();
                *latest = (*latest).max(after);
                let count = waiting.entry(target).or_default();
                *count -= 1;
                if *count == 0 {
                    ready.push_back(target);
                }
            }
        }
        Self {
            latency,
            arrival,
            source_rates,
        }
    }
}

impl GraphFacts {
    pub(super) fn new(topology: &Topology, lifetimes: &Lifetimes) -> Self {
        let walk = Walk::new(topology, lifetimes);
        let alignment = topology
            .outputs()
            .map(|(output, _)| walk.arrival[&output])
            .max()
            .unwrap_or(0);
        let mut derived = Self {
            walk,
            alignment,
            lifetimes: lifetimes.clone(),
            audio: SignalDelays::new(),
            events: SignalDelays::new(),
        };
        derived.add_delays(topology);
        derived.add_lines(topology);
        derived
    }

    /// The delays the timing and the draining wires need: one for each wire and output with slack,
    /// and one for each draining wire that still delivers.
    fn add_delays(&mut self, topology: &Topology) {
        for wire in topology.wires() {
            let slack = self.wire_slack(wire);
            if slack == 0 {
                continue;
            }
            match wire {
                Wire::Audio { from, .. } => self.audio.needed.insert(DelayKey {
                    line: AudioLineSource::Source(from),
                    length: slack,
                    generations: (),
                }),
                Wire::Event { from, to } => {
                    let generations = self.lifetimes.generations(from, to);
                    self.events.needed.insert(DelayKey {
                        line: from,
                        length: slack,
                        generations,
                    })
                }
            };
        }
        for wire in delivering_wires(topology, &self.lifetimes) {
            self.events.needed.insert(DelayKey {
                line: wire.source(),
                length: wire.length().get(),
                generations: wire.generations(),
            });
        }
        for (output, _) in topology.outputs() {
            let slack = self.output_slack(output);
            if let (true, Some(line)) = (slack > 0, output_line(topology, output)) {
                self.audio.needed.insert(DelayKey {
                    line,
                    length: slack,
                    generations: (),
                });
            }
        }
    }

    /// The lines that hold the delays of `add_delays`: one for each source, as long as its longest
    /// delay.
    fn add_lines(&mut self, topology: &Topology) {
        let mut audio: BTreeMap<AudioLineSource, usize> = BTreeMap::new();
        for &DelayKey {
            line: source,
            length: slack,
            ..
        } in &self.audio.needed
        {
            let longest = audio.entry(source).or_default();
            *longest = (*longest).max(slack);
        }
        let mut events: BTreeMap<Port<EventSource>, usize> = BTreeMap::new();
        for &DelayKey {
            line: source,
            length: slack,
            ..
        } in &self.events.needed
        {
            let longest = events.entry(source).or_default();
            *longest = (*longest).max(slack);
        }
        self.audio.lines = DelayLines::new(audio.into_iter().map(|(source, longest)| DelayLine {
            source,
            length: Samples::new(longest),
            size: audio_line_width(topology, source),
        }));
        // A line keeps the events some delay of it delivers: those its source sends now, and those
        // the draining wires from it still carry.
        self.events.lines = DelayLines::new(events.into_iter().map(|(source, longest)| {
            DelayLine {
                source,
                length: Samples::new(longest),
                size: self
                    .lifetimes
                    .draining_from(source)
                    .map(DrainingWire::rate)
                    .fold(self.source_rate(source), Rate::max),
            }
        }));
    }

    /// The rate of the event source `port`; zero for a port the walk did not reach.
    pub(super) fn source_rate(&self, port: Port<EventSource>) -> Rate {
        self.walk
            .source_rates
            .get(&port)
            .copied()
            .unwrap_or(Rate::ZERO)
    }

    /// The delay `wire` needs, in frames.
    pub(super) fn wire_slack(&self, wire: Wire) -> usize {
        let (source, target) = wire.endpoints();
        let arrival = &self.walk.arrival;
        let after = arrival_after(arrival[&source], self.walk.latency[&source]);
        Samples::saturating_from(arrival[&target].saturating_sub(after)).get()
    }

    /// The delay the output `output` needs, in frames.
    pub(super) fn output_slack(&self, output: NodeKey) -> usize {
        Samples::saturating_from(self.alignment.saturating_sub(self.walk.arrival[&output])).get()
    }

    pub(super) fn alignment(&self) -> Alignment {
        Alignment::new(Samples::saturating_from(self.alignment))
    }

    /// The rate of each event source the walk reached.
    pub(super) fn source_rates(&self) -> &BTreeMap<Port<EventSource>, Rate> {
        &self.walk.source_rates
    }

    pub(super) fn arrivals(&self) -> BTreeMap<NodeKey, Arrival> {
        self.walk
            .arrival
            .iter()
            .map(|(&node, &frames)| (node, Arrival::new(Samples::saturating_from(frames))))
            .collect()
    }
}

/// Adds the rates of the event sources of `node`, whose predecessors are all walked: what its
/// declaration states over the rates of its sinks, each the sum of its wires' sources and of the
/// draining wires into it.
fn add_source_rates(
    topology: &Topology,
    lifetimes: &Lifetimes,
    node: NodeKey,
    rates: &mut BTreeMap<Port<EventSource>, Rate>,
) {
    let Some(declaration) = topology.declaration(node) else {
        return;
    };
    let sink_rate = |sink: EventSink| {
        let port = Port::new(node, sink);
        topology
            .event_sources(port)
            .map(|source| rates.get(&source).copied().unwrap_or(Rate::ZERO))
            .chain(lifetimes.draining_into(port).map(DrainingWire::rate))
            .fold(Rate::ZERO, Rate::saturating_add)
    };
    let made: Vec<(Port<EventSource>, Rate)> = ends::event_sources(declaration)
        .map(|source| {
            let releases = declaration.final_call().map_or(Rate::ZERO, Rate::from);
            let rate = declaration
                .event_rate(source, sink_rate)
                .unwrap_or(Rate::ZERO)
                .saturating_add(releases);
            (Port::new(node, source), rate)
        })
        .collect();
    rates.extend(made);
}

/// The draining wires of `lifetimes` that deliver events: those with a line, into a sink the graph
/// has. A wire with no line delivers nothing more; it only counts its rate.
pub(super) fn delivering_wires<'a>(
    topology: &'a Topology,
    lifetimes: &'a Lifetimes,
) -> impl Iterator<Item = &'a DrainingWire> + 'a {
    lifetimes.draining().filter(move |wire| {
        wire.length() > Samples::ZERO
            && topology
                .declaration(wire.sink().node)
                .is_some_and(|declaration| ends::has_event_sink(declaration, wire.sink().index))
    })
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
