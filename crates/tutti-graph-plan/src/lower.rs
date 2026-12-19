//! Lowering: the nodes and wires of a graph become values and operations, in one group for each node
//! and output.
//!
//! A port with no wire reads silence, a port with one wire reads its source's value (or a delay of
//! it, when the wire has slack), and a port with several reads their sum. The delays of the retired
//! wires into a port that still deliver come after its wires. A delay of a line is made once for
//! each line, length and range of plans it delivers. A delay one group reads is in that group, after the group that
//! feeds its line; a delay several groups read is at the end of the group that feeds its line, so no
//! reader waits for anything but the feeder. An output that waits does so on one line: its source's
//! when it has one wire, else the line of its sum.
//!
//! An in-place port changes its input when nothing else needs it: when the call is the input's only
//! reader, no output reads it and it feeds no line. Otherwise, and always for a port with no wire, the
//! port changes a copy made just before the call.

use std::collections::{BTreeMap, BTreeSet};
use tutti_buffers::ChannelCount;
use tutti_graph_node::{AudioSink, AudioSource, Declaration, EventSink, EventSource, Rate};
use tutti_graph_spec::{
    AudioLineSource, AudioSignal, Delay, Duplicate, EventRates, EventSignal, GraphOutput, InPlace,
    Input, Lifetimes, NodeKey, Operation, Port, PortValues, Process, Sent, Site, Sum, Timing,
    Topology, ValueId, Wire,
};
use tutti_units::Samples;

/// An operation and the groups that must run before it beyond the values it reads: the group that
/// feeds the line a delay reads, when the delay is in another group.
#[derive(Clone, Debug)]
pub struct LoweredOperation {
    /// The operation.
    pub operation: Operation,
    /// The groups that must run before it.
    pub after: Vec<usize>,
}

/// The operations that serve one node or output, in the order they run: the delays, sums and copies
/// of its ports, then its `Process`, then the delays it feeds that several groups read.
#[derive(Clone, Debug)]
pub struct Group {
    /// The node or output.
    pub node: NodeKey,
    /// The operations.
    pub operations: Vec<LoweredOperation>,
}

/// What lowering makes: the groups in the graph's order, and the values the program records.
#[derive(Clone, Debug)]
pub struct Lowered {
    /// One group for each node and output, in [`Topology::order`].
    pub groups: Vec<Group>,
    /// The channels of each audio value.
    pub audio: Vec<ChannelCount>,
    /// The rate of each event value.
    pub events: Vec<Rate>,
    /// What each output reads, in key order.
    pub outputs: Vec<GraphOutput>,
}

/// Lowers `graph`, whose timing is `timing` and whose event rates are `rates`, with the wires
/// `lifetimes` states, taking its nodes and outputs in `order`.
#[must_use]
pub fn lower(
    topology: &Topology,
    timing: &Timing,
    rates: &EventRates,
    lifetimes: &Lifetimes,
    order: &[NodeKey],
) -> Lowered {
    let mut lowerer = Lowerer {
        topology,
        timing,
        rates,
        lifetimes,
        group_of: order
            .iter()
            .enumerate()
            .map(|(at, &node)| (node, at))
            .collect(),
        groups: Vec::with_capacity(order.len()),
        audio: Vec::new(),
        events: Vec::new(),
        audio_source: BTreeMap::new(),
        event_source: BTreeMap::new(),
        audio_taps: BTreeMap::new(),
        event_taps: BTreeMap::new(),
        waiting_feeds: BTreeMap::new(),
        audio_fed: BTreeSet::new(),
        event_fed: BTreeSet::new(),
        outputs: Vec::new(),
    };
    for &node in order {
        let group = lowerer.groups.len();
        lowerer.groups.push(Group {
            node,
            operations: Vec::new(),
        });
        lowerer.lower_vertex(group, node);
    }
    lowerer.outputs.sort_by_key(|output| output.node);
    // A feeder lowered after a retired wire's reader feeds its line too.
    for &(from, _, _) in lowerer.event_taps.keys() {
        if let Some(&value) = lowerer.event_source.get(&from) {
            lowerer.event_fed.insert(value);
        }
    }
    lowerer.move_shared_taps();
    lowerer.copy_kept_inputs();
    Lowered {
        groups: lowerer.groups,
        audio: lowerer.audio,
        events: lowerer.events,
        outputs: lowerer.outputs,
    }
}

struct Lowerer<'a> {
    topology: &'a Topology,
    timing: &'a Timing,
    rates: &'a EventRates,
    lifetimes: &'a Lifetimes,
    group_of: BTreeMap<NodeKey, usize>,
    groups: Vec<Group>,
    audio: Vec<ChannelCount>,
    events: Vec<Rate>,
    /// The value each source writes.
    audio_source: BTreeMap<Port<AudioSource>, ValueId<AudioSignal>>,
    event_source: BTreeMap<Port<EventSource>, ValueId<EventSignal>>,
    /// The delay of each line, length and range of plans.
    audio_taps: BTreeMap<(AudioLineSource, usize), ValueId<AudioSignal>>,
    event_taps: BTreeMap<(Port<EventSource>, usize, Sent), ValueId<EventSignal>>,
    /// The groups that read, through a retired wire, the line of a node not lowered yet: its call
    /// runs after them, so the feed of the line never runs beside the read.
    waiting_feeds: BTreeMap<NodeKey, Vec<usize>>,
    /// The values that feed a line.
    audio_fed: BTreeSet<ValueId<AudioSignal>>,
    event_fed: BTreeSet<ValueId<EventSignal>>,
    outputs: Vec<GraphOutput>,
}

/// The id of the value at `position`. A position past `u32::MAX` gives `u32::MAX`: `draft` refuses
/// a lowering with that many values before any id is used.
fn id<K>(position: usize) -> ValueId<K> {
    ValueId::new(u32::try_from(position).unwrap_or(u32::MAX))
}

impl Lowerer<'_> {
    fn push(&mut self, group: usize, operation: Operation, after: Vec<usize>) {
        self.groups[group]
            .operations
            .push(LoweredOperation { operation, after });
    }

    fn new_audio(&mut self, width: ChannelCount) -> ValueId<AudioSignal> {
        self.audio.push(width);
        id(self.audio.len() - 1)
    }

    fn new_event(&mut self, rate: Rate) -> ValueId<EventSignal> {
        self.events.push(rate);
        id(self.events.len() - 1)
    }

    fn slack(&self, site: Site) -> usize {
        self.timing.slack(site).expect("a site of the graph").get()
    }

    fn lower_vertex(&mut self, group: usize, node: NodeKey) {
        let topology = self.topology;
        let declaration = topology
            .declaration(node)
            .expect("the order names the graph's nodes");
        if topology.is_output(node) {
            let (input, map) = declaration
                .audio_inputs()
                .iter()
                .next()
                .expect("an output has one input");
            let port = Port::new(node, AudioSink::Input(input));
            let value = self.audio_reading(group, port, map.channels());
            let value = self.delay_output(group, node, port, value);
            self.outputs.push(GraphOutput { node, value });
            return;
        }
        let process = self.process(group, node, declaration);
        let mut waited = self.waiting_feeds.remove(&node).unwrap_or_default();
        waited.retain(|&reader| reader != group);
        waited.sort_unstable();
        waited.dedup();
        self.push(group, Operation::Process(process), waited);
    }

    /// The `Process` of `node`: what each port reads, and a new value for each port it writes.
    fn process(&mut self, group: usize, node: NodeKey, declaration: &Declaration) -> Process {
        let audio_inputs: Vec<Input<AudioSignal>> = declaration
            .audio_inputs()
            .iter()
            .map(|(port, map)| {
                self.audio_reading(
                    group,
                    Port::new(node, AudioSink::Input(port)),
                    map.channels(),
                )
            })
            .collect();
        let audio_in_place: Vec<InPlace<AudioSignal>> = declaration
            .audio_muts()
            .iter()
            .map(|(port, map)| {
                let width = map.channels();
                let reading =
                    self.audio_reading(group, Port::new(node, AudioSink::Mut(port)), width);
                let input = self.audio_value_of(group, reading, width);
                let output = self.new_audio(width);
                self.audio_source
                    .insert(Port::new(node, AudioSource::Mut(port)), output);
                InPlace { input, output }
            })
            .collect();
        let audio_outputs: Vec<ValueId<AudioSignal>> = declaration
            .audio_outputs()
            .iter()
            .map(|(port, map)| {
                let value = self.new_audio(map.channels());
                self.audio_source
                    .insert(Port::new(node, AudioSource::Output(port)), value);
                value
            })
            .collect();
        let event_inputs: Vec<Input<EventSignal>> = declaration
            .event_inputs()
            .iter()
            .map(|(port, ())| self.event_reading(group, Port::new(node, EventSink::Input(port))))
            .collect();
        let event_in_place: Vec<InPlace<EventSignal>> = declaration
            .event_muts()
            .iter()
            .map(|(port, _)| {
                let reading = self.event_reading(group, Port::new(node, EventSink::Mut(port)));
                let input = self.event_value_of(group, reading);
                let source = Port::new(node, EventSource::Mut(port));
                let output = self.new_event(self.source_rate(source));
                self.event_source.insert(source, output);
                InPlace { input, output }
            })
            .collect();
        let event_outputs: Vec<ValueId<EventSignal>> = declaration
            .event_outputs()
            .iter()
            .map(|(port, _)| {
                let source = Port::new(node, EventSource::Output(port));
                let value = self.new_event(self.source_rate(source));
                self.event_source.insert(source, value);
                value
            })
            .collect();
        Process::new(
            node,
            PortValues::new(audio_inputs, audio_outputs, audio_in_place),
            PortValues::new(event_inputs, event_outputs, event_in_place),
        )
    }

    fn source_rate(&self, source: Port<EventSource>) -> Rate {
        self.rates.source(source).expect("a port of the graph")
    }

    /// The value an in-place audio port starts from: what it reads, or a copy of silence.
    fn audio_value_of(
        &mut self,
        group: usize,
        reading: Input<AudioSignal>,
        width: ChannelCount,
    ) -> ValueId<AudioSignal> {
        match reading {
            Input::Value(value) => value,
            Input::Silence(_) => {
                let copy = self.new_audio(width);
                let operation = Operation::DuplicateAudio(Duplicate {
                    input: reading,
                    output: copy,
                });
                self.push(group, operation, Vec::new());
                copy
            }
        }
    }

    /// The value an in-place event port starts from: what it reads, or a copy of no event.
    fn event_value_of(
        &mut self,
        group: usize,
        reading: Input<EventSignal>,
    ) -> ValueId<EventSignal> {
        match reading {
            Input::Value(value) => value,
            Input::Silence(()) => {
                let copy = self.new_event(Rate::ZERO);
                let operation = Operation::DuplicateEvents(Duplicate {
                    input: reading,
                    output: copy,
                });
                self.push(group, operation, Vec::new());
                copy
            }
        }
    }

    /// What the audio sink `port` of width `width` reads: silence, its one wire's value, or the sum of
    /// its wires, made in `group`.
    fn audio_reading(
        &mut self,
        group: usize,
        port: Port<AudioSink>,
        width: ChannelCount,
    ) -> Input<AudioSignal> {
        let topology = self.topology;
        let values: Vec<ValueId<AudioSignal>> = topology
            .audio_sources(port)
            .map(|from| {
                let slack = self.slack(Site::Wire(Wire::Audio { from, to: port }));
                self.audio_through(group, from, slack)
            })
            .collect();
        match values[..] {
            [] => Input::Silence(width),
            [value] => Input::Value(value),
            _ => {
                let output = self.new_audio(width);
                let operation = Operation::SumAudio(Sum {
                    port,
                    inputs: values.into(),
                    output,
                });
                self.push(group, operation, Vec::new());
                Input::Value(output)
            }
        }
    }

    /// What the event sink `port` reads: no event, its one wire's value, or the merge of its wires,
    /// made in `group`.
    fn event_reading(&mut self, group: usize, port: Port<EventSink>) -> Input<EventSignal> {
        let topology = self.topology;
        let mut values: Vec<ValueId<EventSignal>> = topology
            .event_sources(port)
            .map(|from| {
                let slack = self.slack(Site::Wire(Wire::Event { from, to: port }));
                let sent = self.lifetimes.sent(from, port);
                self.event_through(group, from, slack, sent)
            })
            .collect();
        let lifetimes = self.lifetimes;
        for wire in lifetimes
            .retired_into(port)
            .filter(|wire| wire.length() > Samples::ZERO)
        {
            let value = self.event_tap(
                group,
                wire.from(),
                wire.length().get(),
                wire.sent(),
                wire.rate(),
            );
            values.push(value);
        }
        match values[..] {
            [] => Input::Silence(()),
            [value] => Input::Value(value),
            _ => {
                let rate = values.iter().fold(Rate::ZERO, |total, value| {
                    total.saturating_add(self.events[value.get() as usize])
                });
                let output = self.new_event(rate);
                let operation = Operation::SumEvents(Sum {
                    port,
                    inputs: values.into(),
                    output,
                });
                self.push(group, operation, Vec::new());
                Input::Value(output)
            }
        }
    }

    /// What a wire from `from` brings, `slack` frames late.
    fn audio_through(
        &mut self,
        group: usize,
        from: Port<AudioSource>,
        slack: usize,
    ) -> ValueId<AudioSignal> {
        let value = self.audio_source[&from];
        if slack == 0 {
            return value;
        }
        let feeder = self.group_of[&from.node];
        self.audio_tap(group, AudioLineSource::Source(from), value, feeder, slack)
    }

    /// What a wire from `from` brings, `slack` frames late: of the events of the plans `sent`.
    fn event_through(
        &mut self,
        group: usize,
        from: Port<EventSource>,
        slack: usize,
        sent: Sent,
    ) -> ValueId<EventSignal> {
        if slack == 0 {
            return self.event_source[&from];
        }
        let rate = self.rates.source(from).unwrap_or(Rate::ZERO);
        self.event_tap(group, from, slack, sent, rate)
    }

    /// The delay of `length` frames on the event line of `from`, of the events of the plans `sent`,
    /// as large as `rate`, the rate of the wire it serves;
    /// made in `group`, the first reader's, if there is none yet. It runs after the group that feeds
    /// the line. A retired wire's delay reads only what earlier plans fed, so when the feeder comes
    /// later in the order, the feeder waits for it instead; a line whose source the graph no longer
    /// has is fed by nothing.
    fn event_tap(
        &mut self,
        group: usize,
        from: Port<EventSource>,
        length: usize,
        sent: Sent,
        rate: Rate,
    ) -> ValueId<EventSignal> {
        if let Some(&tap) = self.event_taps.get(&(from, length, sent)) {
            return tap;
        }
        let output = self.new_event(rate);
        self.event_taps.insert((from, length, sent), output);
        let feeder = match self.event_source.get(&from) {
            Some(&value) => {
                self.event_fed.insert(value);
                after(self.group_of[&from.node], group)
            }
            None => {
                if let Some(&feeder) = self.group_of.get(&from.node)
                    && feeder > group
                {
                    self.waiting_feeds.entry(from.node).or_default().push(group);
                }
                Vec::new()
            }
        };
        let operation = Operation::DelayEvents(Delay {
            line: from,
            length: Samples::new(length),
            sent,
            output,
        });
        self.push(group, operation, feeder);
        output
    }

    /// The delay of `length` frames on the audio line `line`, which `fed` feeds from the group
    /// `feeder`; made in `group`, the first reader's, if there is none yet.
    fn audio_tap(
        &mut self,
        group: usize,
        line: AudioLineSource,
        fed: ValueId<AudioSignal>,
        feeder: usize,
        length: usize,
    ) -> ValueId<AudioSignal> {
        if let Some(&tap) = self.audio_taps.get(&(line, length)) {
            return tap;
        }
        let output = self.new_audio(self.audio[fed.get() as usize]);
        self.audio_taps.insert((line, length), output);
        self.audio_fed.insert(fed);
        let operation = Operation::DelayAudio(Delay {
            line,
            length: Samples::new(length),
            sent: (),
            output,
        });
        self.push(group, operation, after(feeder, group));
        output
    }

    /// What the output `node` reads: `reading`, delayed to the alignment when the output has slack.
    fn delay_output(
        &mut self,
        group: usize,
        node: NodeKey,
        port: Port<AudioSink>,
        reading: Input<AudioSignal>,
    ) -> Input<AudioSignal> {
        let slack = self.slack(Site::Output(node));
        let Input::Value(value) = reading else {
            return reading;
        };
        if slack == 0 {
            return reading;
        }
        let sources: Vec<Port<AudioSource>> = self.topology.audio_sources(port).collect();
        let (line, fed, feeder) = match sources[..] {
            [from] => (
                AudioLineSource::Source(from),
                self.audio_source[&from],
                self.group_of[&from.node],
            ),
            _ => (AudioLineSource::Output(node), value, group),
        };
        Input::Value(self.audio_tap(group, line, fed, feeder, slack))
    }

    /// Moves each delay that several groups read to the end of the group that feeds its line, which is
    /// then the end of its task: that group has an edge to each reader, so no chain goes on past it.
    fn move_shared_taps(&mut self) {
        let mut audio_readers = vec![BTreeSet::new(); self.audio.len()];
        let mut event_readers = vec![BTreeSet::new(); self.events.len()];
        for (index, group) in self.groups.iter().enumerate() {
            for lowered in &group.operations {
                for value in lowered.operation.reads::<AudioSignal>() {
                    audio_readers[value.get() as usize].insert(index);
                }
                for value in lowered.operation.reads::<EventSignal>() {
                    event_readers[value.get() as usize].insert(index);
                }
            }
        }
        for output in &self.outputs {
            if let Input::Value(value) = output.value {
                audio_readers[value.get() as usize].insert(self.group_of[&output.node]);
            }
        }
        for index in 0..self.groups.len() {
            let operations = std::mem::take(&mut self.groups[index].operations);
            let mut kept = Vec::with_capacity(operations.len());
            for lowered in operations {
                let readers = match &lowered.operation {
                    Operation::DelayAudio(delay) => {
                        audio_readers[delay.output.get() as usize].len()
                    }
                    Operation::DelayEvents(delay) => {
                        event_readers[delay.output.get() as usize].len()
                    }
                    _ => 0,
                };
                match lowered.after[..] {
                    [feeder] if readers > 1 => {
                        self.groups[feeder].operations.push(LoweredOperation {
                            operation: lowered.operation,
                            after: Vec::new(),
                        })
                    }
                    _ => kept.push(lowered),
                }
            }
            self.groups[index].operations = kept;
        }
    }

    /// Gives an in-place port a copy of its input when the call cannot change the input itself: when
    /// something else reads it, an output reads it, or it feeds a line. The copy is made in the call's
    /// group, just before the call.
    fn copy_kept_inputs(&mut self) {
        let mut audio_reads = vec![0usize; self.audio.len()];
        let mut event_reads = vec![0usize; self.events.len()];
        for group in &self.groups {
            for lowered in &group.operations {
                for value in lowered.operation.reads::<AudioSignal>() {
                    audio_reads[value.get() as usize] += 1;
                }
                for value in lowered.operation.reads::<EventSignal>() {
                    event_reads[value.get() as usize] += 1;
                }
            }
        }
        for output in &self.outputs {
            if let Input::Value(value) = output.value {
                audio_reads[value.get() as usize] += 1;
            }
        }
        for index in 0..self.groups.len() {
            let Some(at) = self.groups[index]
                .operations
                .iter()
                .position(|lowered| matches!(lowered.operation, Operation::Process(_)))
            else {
                continue;
            };
            let Operation::Process(mut process) =
                self.groups[index].operations[at].operation.clone()
            else {
                unreachable!("found as a Process");
            };
            let mut copies = Vec::new();
            for port in process.audio.in_place.iter_mut() {
                let value = port.input;
                let kept = audio_reads[value.get() as usize] > 1 || self.audio_fed.contains(&value);
                if kept {
                    let copy = self.new_audio(self.audio[value.get() as usize]);
                    copies.push(Operation::DuplicateAudio(Duplicate {
                        input: Input::Value(value),
                        output: copy,
                    }));
                    port.input = copy;
                }
            }
            for port in process.events.in_place.iter_mut() {
                let value = port.input;
                let kept = event_reads[value.get() as usize] > 1 || self.event_fed.contains(&value);
                if kept {
                    let copy = self.new_event(self.events[value.get() as usize]);
                    copies.push(Operation::DuplicateEvents(Duplicate {
                        input: Input::Value(value),
                        output: copy,
                    }));
                    port.input = copy;
                }
            }
            self.groups[index].operations[at].operation = Operation::Process(process);
            for (offset, operation) in copies.into_iter().enumerate() {
                self.groups[index].operations.insert(
                    at + offset,
                    LoweredOperation {
                        operation,
                        after: Vec::new(),
                    },
                );
            }
        }
    }
}

/// The groups a delay in `group` waits for: the group `feeder` that feeds its line, unless it is the
/// same group.
fn after(feeder: usize, group: usize) -> Vec<usize> {
    if feeder == group {
        Vec::new()
    } else {
        vec![feeder]
    }
}
