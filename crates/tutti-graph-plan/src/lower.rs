//! Lowering: the nodes and wires of a graph become values and operations, in one group for each
//! node and output.
//!
//! A port with no wire reads silence, a port with one wire reads its source's value (or a delay of
//! it, when the wire has slack), and a port with several reads their sum. The delays of the
//! draining wires into a port that still deliver come after its wires. A delay of a line is made
//! once for each line, length and range of plans it delivers. A delay one group reads is in that
//! group, after the group that feeds its line; a delay several groups read is at the end of the
//! group that feeds its line, so no reader waits for anything but the feeder. An output that waits
//! does so on one line, its own, which the sum of its wires feeds, even of one wire.
//!
//! An in-place port changes its input when nothing else needs it: when the call is the input's only
//! reader, no output reads it and it feeds no line. Otherwise, and always for a port with no wire,
//! the port changes a copy made just before the call.

use std::collections::{BTreeMap, BTreeSet};
use tutti_buffers::ChannelCount;
use tutti_graph_node::{
    AudioInPlace, AudioSink, AudioSource, Declaration, EventInPlace, EventSink, EventSource, Rate,
};
use tutti_graph_spec::{
    AudioLineSource, AudioSignal, Delay, EventRates, EventSignal, GenerationRange, GraphOutput,
    InPlace, Input, Lifetimes, NodeCall, NodeKey, Operation, Port, PortValues, Site, Sum, Timing,
    Topology, ValueCopy, ValueId, Wire,
};
use tutti_units::Samples;

/// The position of a [`NodeGroup`] in [`Lowering::groups`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct GroupId(usize);

impl GroupId {
    /// The group at position `index`.
    #[must_use]
    pub(crate) const fn new(index: usize) -> Self {
        Self(index)
    }

    /// The position.
    #[must_use]
    pub(crate) const fn index(self) -> usize {
        self.0
    }
}

/// An operation and the groups that must run before it beyond the values it reads: the group that
/// feeds the line a delay reads, when the delay is in another group.
#[derive(Clone, Debug)]
pub(crate) struct GroupOperation {
    /// The operation.
    pub operation: Operation,
    /// The groups that must run before it.
    pub waits_for: Vec<GroupId>,
}

/// The operations that are of one node or output, in the order they run: the delays, sums and
/// copies of its ports, then its `NodeCall`, then the delays it feeds that several groups read.
#[derive(Clone, Debug)]
pub(crate) struct NodeGroup {
    /// The node or output.
    pub node: NodeKey,
    /// The operations.
    pub operations: Vec<GroupOperation>,
}

/// What lowering makes: the groups in the graph's order, and the values the program records.
#[derive(Clone, Debug)]
pub(crate) struct Lowering {
    /// One group for each node and output, in [`Topology::topological_order`].
    pub groups: Vec<NodeGroup>,
    /// The channels of each audio value.
    pub audio_widths: Vec<ChannelCount>,
    /// The rate of each event value.
    pub event_rates: Vec<Rate>,
    /// What each output reads, in key order.
    pub outputs: Vec<GraphOutput>,
}

/// Lowers `graph`, whose timing is `timing` and whose event rates are `rates`, with the wires
/// `lifetimes` states, taking its nodes and outputs in `order`.
#[must_use]
pub(crate) fn lower(
    topology: &Topology,
    timing: &Timing,
    rates: &EventRates,
    lifetimes: &Lifetimes,
    order: &[NodeKey],
) -> Lowering {
    let mut lowerer = Lowerer {
        input: LowerInput {
            topology,
            timing,
            rates,
            lifetimes,
        },
        out: Lowering {
            groups: Vec::with_capacity(order.len()),
            audio_widths: Vec::new(),
            event_rates: Vec::new(),
            outputs: Vec::new(),
        },
        sources: Sources {
            group_of: order
                .iter()
                .enumerate()
                .map(|(at, &node)| (node, at))
                .collect(),
            audio: BTreeMap::new(),
            events: BTreeMap::new(),
        },
        delays: Delays::default(),
        readers_waiting_on_feeder: BTreeMap::new(),
    };
    for &node in order {
        let group = lowerer.out.groups.len();
        lowerer.out.groups.push(NodeGroup {
            node,
            operations: Vec::new(),
        });
        lowerer.lower_node(group, node);
    }
    lowerer.out.outputs.sort_by_key(|output| output.node);
    // A feeder lowered after a draining wire's reader feeds its line too.
    for line in lowerer.delays.events.keys() {
        if let Some(&value) = lowerer.sources.events.get(&line.from) {
            lowerer.delays.event_line_feeds.insert(value);
        }
    }
    lowerer.move_shared_delays();
    lowerer.copy_inputs_still_read();
    lowerer.out
}

/// What lowering reads and never writes.
#[derive(Clone, Copy)]
struct LowerInput<'a> {
    topology: &'a Topology,
    timing: &'a Timing,
    rates: &'a EventRates,
    lifetimes: &'a Lifetimes,
}

/// Where each node's and output's values come from.
struct Sources {
    /// The group of each node and output, by its position in the order.
    group_of: BTreeMap<NodeKey, usize>,
    /// The value each source writes.
    audio: BTreeMap<Port<AudioSource>, ValueId<AudioSignal>>,
    events: BTreeMap<Port<EventSource>, ValueId<EventSignal>>,
}

/// The delays made so far, and the values that feed their lines.
#[derive(Default)]
struct Delays {
    /// The delay of each line, length and range of plans.
    audio: BTreeMap<AudioDelayKey, ValueId<AudioSignal>>,
    events: BTreeMap<EventLine, ValueId<EventSignal>>,
    /// The values that feed a line.
    audio_line_feeds: BTreeSet<ValueId<AudioSignal>>,
    event_line_feeds: BTreeSet<ValueId<EventSignal>>,
}

impl Lowering {
    fn push(&mut self, group: usize, operation: Operation, after: Vec<usize>) {
        self.groups[group].operations.push(GroupOperation {
            operation,
            waits_for: after.into_iter().map(GroupId::new).collect(),
        });
    }

    fn add_audio_value(&mut self, width: ChannelCount) -> ValueId<AudioSignal> {
        self.audio_widths.push(width);
        ValueId::from_position(self.audio_widths.len() - 1)
    }

    fn add_event_value(&mut self, rate: Rate) -> ValueId<EventSignal> {
        self.event_rates.push(rate);
        ValueId::from_position(self.event_rates.len() - 1)
    }
}

struct Lowerer<'a> {
    input: LowerInput<'a>,
    /// What is made so far.
    out: Lowering,
    sources: Sources,
    delays: Delays,
    /// The groups that read, through a draining wire, the line of a node not lowered yet: its call
    /// runs after them, so the feed of the line never runs beside the read.
    readers_waiting_on_feeder: BTreeMap<NodeKey, Vec<usize>>,
}

impl Lowerer<'_> {
    fn slack(&self, site: Site) -> usize {
        self.input
            .timing
            .slack(site)
            .expect("a site of the graph")
            .get()
    }

    fn lower_node(&mut self, group: usize, node: NodeKey) {
        let topology = self.input.topology;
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
            let value = self.audio_input(group, port, map.channels());
            let value = self.delay_output(group, node, port, value);
            self.out.outputs.push(GraphOutput { node, value });
            return;
        }
        let call = self.node_call(group, node, declaration);
        let mut waited = self
            .readers_waiting_on_feeder
            .remove(&node)
            .unwrap_or_default();
        waited.retain(|&reader| reader != group);
        waited.sort_unstable();
        waited.dedup();
        self.out.push(group, Operation::Call(call), waited);
    }

    /// The `NodeCall` of `node`: what each port reads, and a new value for each port it writes.
    fn node_call(&mut self, group: usize, node: NodeKey, declaration: &Declaration) -> NodeCall {
        let audio = self.audio_port_values(group, node, declaration);
        let events = self.event_port_values(group, node, declaration);
        NodeCall::new(node, audio, events)
    }

    /// The audio values `node` reads, changes in place and writes. Inputs and in-place ports are
    /// read before any value of the node's own is made.
    fn audio_port_values(
        &mut self,
        group: usize,
        node: NodeKey,
        declaration: &Declaration,
    ) -> PortValues<AudioSignal> {
        let inputs: Vec<_> = declaration
            .audio_inputs()
            .iter()
            .map(|(port, map)| {
                let sink = Port::new(node, AudioSink::Input(port));
                self.audio_input(group, sink, map.channels())
            })
            .collect();
        let in_place: Vec<_> = declaration
            .audio_in_places()
            .iter()
            .map(|(port, map)| self.audio_in_place(group, node, port, map.channels()))
            .collect();
        let outputs: Vec<_> = declaration
            .audio_outputs()
            .iter()
            .map(|(port, map)| {
                let value = self.out.add_audio_value(map.channels());
                let source = Port::new(node, AudioSource::Output(port));
                self.sources.audio.insert(source, value);
                value
            })
            .collect();
        PortValues::new(inputs, outputs, in_place)
    }

    /// The in-place audio port `port` of `node`: the value it starts from and a new value it ends
    /// with, which the port's source writes.
    fn audio_in_place(
        &mut self,
        group: usize,
        node: NodeKey,
        port: AudioInPlace,
        width: ChannelCount,
    ) -> InPlace<AudioSignal> {
        let reading = self.audio_input(group, Port::new(node, AudioSink::InPlace(port)), width);
        let input = self.audio_writable_value(group, reading, width);
        let output = self.out.add_audio_value(width);
        self.sources
            .audio
            .insert(Port::new(node, AudioSource::InPlace(port)), output);
        InPlace { input, output }
    }

    /// The event values `node` reads, changes in place and writes, in the order of
    /// [`Self::audio_port_values`].
    fn event_port_values(
        &mut self,
        group: usize,
        node: NodeKey,
        declaration: &Declaration,
    ) -> PortValues<EventSignal> {
        let inputs: Vec<_> = declaration
            .event_inputs()
            .iter()
            .map(|(port, ())| self.event_input(group, Port::new(node, EventSink::Input(port))))
            .collect();
        let in_place: Vec<_> = declaration
            .event_in_places()
            .iter()
            .map(|(port, _)| self.event_in_place(group, node, port))
            .collect();
        let outputs: Vec<_> = declaration
            .event_outputs()
            .iter()
            .map(|(port, _)| {
                let source = Port::new(node, EventSource::Output(port));
                let value = self.out.add_event_value(self.source_rate(source));
                self.sources.events.insert(source, value);
                value
            })
            .collect();
        PortValues::new(inputs, outputs, in_place)
    }

    /// The in-place event port `port` of `node`: the value it starts from and a new value it ends
    /// with, which the port's source writes.
    fn event_in_place(
        &mut self,
        group: usize,
        node: NodeKey,
        port: EventInPlace,
    ) -> InPlace<EventSignal> {
        let reading = self.event_input(group, Port::new(node, EventSink::InPlace(port)));
        let input = self.event_writable_value(group, reading);
        let source = Port::new(node, EventSource::InPlace(port));
        let output = self.out.add_event_value(self.source_rate(source));
        self.sources.events.insert(source, output);
        InPlace { input, output }
    }

    fn source_rate(&self, source: Port<EventSource>) -> Rate {
        self.input
            .rates
            .source(source)
            .expect("a port of the graph")
    }

    /// The value an in-place audio port starts from: what it reads, or a copy of silence.
    fn audio_writable_value(
        &mut self,
        group: usize,
        reading: Input<AudioSignal>,
        width: ChannelCount,
    ) -> ValueId<AudioSignal> {
        match reading {
            Input::Value(value) => value,
            Input::Silence(_) => {
                let copy = self.out.add_audio_value(width);
                let operation = Operation::CopyAudio(ValueCopy {
                    input: reading,
                    output: copy,
                });
                self.out.push(group, operation, Vec::new());
                copy
            }
        }
    }

    /// The value an in-place event port starts from: what it reads, or a copy of no event.
    fn event_writable_value(
        &mut self,
        group: usize,
        reading: Input<EventSignal>,
    ) -> ValueId<EventSignal> {
        match reading {
            Input::Value(value) => value,
            Input::Silence(()) => {
                let copy = self.out.add_event_value(Rate::ZERO);
                let operation = Operation::CopyEvents(ValueCopy {
                    input: reading,
                    output: copy,
                });
                self.out.push(group, operation, Vec::new());
                copy
            }
        }
    }

    /// What the audio sink `port` of width `width` reads: silence, its one wire's value, or the sum
    /// of its wires, made in `group`.
    fn audio_input(
        &mut self,
        group: usize,
        port: Port<AudioSink>,
        width: ChannelCount,
    ) -> Input<AudioSignal> {
        let topology = self.input.topology;
        let values: Vec<ValueId<AudioSignal>> = topology
            .audio_sources(port)
            .map(|from| {
                let slack = self.slack(Site::Wire(Wire::Audio { from, to: port }));
                self.audio_after_delay(group, from, slack)
            })
            .collect();
        match values[..] {
            [] => Input::Silence(width),
            [value] => Input::Value(value),
            _ => Input::Value(self.sum_audio(group, port, width, values)),
        }
    }

    /// The sum of `values`, of width `width`, at the sink `port`, made in `group`.
    fn sum_audio(
        &mut self,
        group: usize,
        port: Port<AudioSink>,
        width: ChannelCount,
        values: Vec<ValueId<AudioSignal>>,
    ) -> ValueId<AudioSignal> {
        let output = self.out.add_audio_value(width);
        let operation = Operation::SumAudio(Sum {
            port,
            inputs: values.into(),
            output,
        });
        self.out.push(group, operation, Vec::new());
        output
    }

    /// What the event sink `port` reads: no event, its one wire's value, or the merge of its wires,
    /// made in `group`.
    fn event_input(&mut self, group: usize, port: Port<EventSink>) -> Input<EventSignal> {
        let mut values = self.live_event_values(group, port);
        values.extend(self.draining_event_values(group, port));
        match values[..] {
            [] => Input::Silence(()),
            [value] => Input::Value(value),
            _ => Input::Value(self.merge_events(group, port, values)),
        }
    }

    /// The value each wire into the event sink `port` brings.
    fn live_event_values(
        &mut self,
        group: usize,
        port: Port<EventSink>,
    ) -> Vec<ValueId<EventSignal>> {
        let topology = self.input.topology;
        topology
            .event_sources(port)
            .map(|from| {
                let slack = self.slack(Site::Wire(Wire::Event { from, to: port }));
                let generations = self.input.lifetimes.generations(from, port);
                self.event_after_delay(group, from, slack, generations)
            })
            .collect()
    }

    /// The delay of each draining wire into `port` that still delivers.
    fn draining_event_values(
        &mut self,
        group: usize,
        port: Port<EventSink>,
    ) -> Vec<ValueId<EventSignal>> {
        let lifetimes = self.input.lifetimes;
        lifetimes
            .draining_into(port)
            .filter(|wire| wire.length() > Samples::ZERO)
            .map(|wire| {
                let line = EventLine {
                    from: wire.source(),
                    length: wire.length().get(),
                    generations: wire.generations(),
                };
                self.event_delay(group, line, wire.rate())
            })
            .collect()
    }

    /// The sum of `values`, made in `group`, whose rate is the sum of their rates.
    fn merge_events(
        &mut self,
        group: usize,
        port: Port<EventSink>,
        values: Vec<ValueId<EventSignal>>,
    ) -> ValueId<EventSignal> {
        let rate = values.iter().fold(Rate::ZERO, |total, value| {
            total.saturating_add(self.out.event_rates[value.get() as usize])
        });
        let output = self.out.add_event_value(rate);
        let operation = Operation::SumEvents(Sum {
            port,
            inputs: values.into(),
            output,
        });
        self.out.push(group, operation, Vec::new());
        output
    }

    /// What a wire from `from` brings, `slack` frames late.
    fn audio_after_delay(
        &mut self,
        group: usize,
        from: Port<AudioSource>,
        slack: usize,
    ) -> ValueId<AudioSignal> {
        let value = self.sources.audio[&from];
        if slack == 0 {
            return value;
        }
        let feeder = self.sources.group_of[&from.node];
        self.audio_delay(group, AudioLineSource::Source(from), value, feeder, slack)
    }

    /// What a wire from `from` brings, `slack` frames late: of the events of the plans `sent`.
    fn event_after_delay(
        &mut self,
        group: usize,
        from: Port<EventSource>,
        slack: usize,
        generations: GenerationRange,
    ) -> ValueId<EventSignal> {
        if slack == 0 {
            return self.sources.events[&from];
        }
        let rate = self.input.rates.source(from).unwrap_or(Rate::ZERO);
        let line = EventLine {
            from,
            length: slack,
            generations,
        };
        self.event_delay(group, line, rate)
    }

    /// The delay on the event line `line`, as large as `rate`, the rate of the wire it delays; made
    /// in `group`, the first reader's, if there is none yet. It runs after the group that feeds the
    /// line.
    fn event_delay(&mut self, group: usize, line: EventLine, rate: Rate) -> ValueId<EventSignal> {
        if let Some(&delay) = self.delays.events.get(&line) {
            return delay;
        }
        let output = self.out.add_event_value(rate);
        self.delays.events.insert(line, output);
        let after = self.event_delay_dependencies(group, line.from);
        let operation = Operation::DelayEvents(Delay {
            line: line.from,
            length: Samples::new(line.length),
            generations: line.generations,
            output,
        });
        self.out.push(group, operation, after);
        output
    }

    /// The groups a delay in `group` on the event line of `from` waits for. A draining wire's delay
    /// reads only what earlier plans fed, so when the feeder comes later in the order, the feeder
    /// waits for the delay instead; a line whose source the graph no longer has is fed by nothing.
    fn event_delay_dependencies(&mut self, group: usize, from: Port<EventSource>) -> Vec<usize> {
        if let Some(&value) = self.sources.events.get(&from) {
            self.delays.event_line_feeds.insert(value);
            return feeder_dependencies(self.sources.group_of[&from.node], group);
        }
        if let Some(&feeder) = self.sources.group_of.get(&from.node)
            && feeder > group
        {
            self.readers_waiting_on_feeder
                .entry(from.node)
                .or_default()
                .push(group);
        }
        Vec::new()
    }

    /// The delay of `length` frames on the audio line `line`, which `fed` feeds from the group
    /// `feeder`; made in `group`, the first reader's, if there is none yet.
    fn audio_delay(
        &mut self,
        group: usize,
        line: AudioLineSource,
        fed: ValueId<AudioSignal>,
        feeder: usize,
        length: usize,
    ) -> ValueId<AudioSignal> {
        let key = AudioDelayKey { line, length };
        if let Some(&delay) = self.delays.audio.get(&key) {
            return delay;
        }
        let output = self
            .out
            .add_audio_value(self.out.audio_widths[fed.get() as usize]);
        self.delays.audio.insert(key, output);
        self.delays.audio_line_feeds.insert(fed);
        let operation = Operation::DelayAudio(Delay {
            line,
            length: Samples::new(length),
            generations: (),
            output,
        });
        self.out
            .push(group, operation, feeder_dependencies(feeder, group));
        output
    }

    /// What the output `node` reads: `reading`, delayed to the alignment when the output has slack.
    /// The delay is in a line of the output's own, which a sum feeds even of one wire, so it goes on
    /// holding what the output was given when wires come and go.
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
        let summed = if self.input.topology.audio_sources(port).count() == 1 {
            let width = self.out.audio_widths[value.get() as usize];
            self.sum_audio(group, port, width, vec![value])
        } else {
            value
        };
        let line = AudioLineSource::Output(node);
        Input::Value(self.audio_delay(group, line, summed, group, slack))
    }

    /// Moves each delay that several groups read to the end of the group that feeds its line, which
    /// is then the end of its task: that group has an edge to each reader, so no chain goes on past
    /// it.
    fn move_shared_delays(&mut self) {
        let readers = self.readers();
        for index in 0..self.out.groups.len() {
            let operations = std::mem::take(&mut self.out.groups[index].operations);
            let mut kept = Vec::with_capacity(operations.len());
            for grouped in operations {
                match grouped.waits_for[..] {
                    [feeder] if readers.delay_reader_count(&grouped.operation) > 1 => {
                        self.out.groups[feeder.index()]
                            .operations
                            .push(GroupOperation {
                                operation: grouped.operation,
                                waits_for: Vec::new(),
                            });
                    }
                    _ => kept.push(grouped),
                }
            }
            self.out.groups[index].operations = kept;
        }
    }

    /// The groups that read each value; an output counts as a reader in its own group.
    fn readers(&self) -> Readers {
        let mut readers = Readers {
            audio: vec![BTreeSet::new(); self.out.audio_widths.len()],
            events: vec![BTreeSet::new(); self.out.event_rates.len()],
        };
        for (index, group) in self.out.groups.iter().enumerate() {
            for grouped in &group.operations {
                for value in grouped.operation.reads::<AudioSignal>() {
                    readers.audio[value.get() as usize].insert(index);
                }
                for value in grouped.operation.reads::<EventSignal>() {
                    readers.events[value.get() as usize].insert(index);
                }
            }
        }
        for output in &self.out.outputs {
            if let Input::Value(value) = output.value {
                readers.audio[value.get() as usize].insert(self.sources.group_of[&output.node]);
            }
        }
        readers
    }

    /// Gives an in-place port a copy of its input when the call cannot change the input itself:
    /// when something else reads it, an output reads it, or it feeds a line. The copy is made in
    /// the call's group, just before the call.
    fn copy_inputs_still_read(&mut self) {
        let reads = self.read_counts();
        for index in 0..self.out.groups.len() {
            self.copy_inputs_still_read_of(index, &reads);
        }
    }

    /// The number of operations and outputs that read each value.
    fn read_counts(&self) -> ReadCounts {
        let mut reads = ReadCounts {
            audio: vec![0; self.out.audio_widths.len()],
            events: vec![0; self.out.event_rates.len()],
        };
        for group in &self.out.groups {
            for grouped in &group.operations {
                for value in grouped.operation.reads::<AudioSignal>() {
                    reads.audio[value.get() as usize] += 1;
                }
                for value in grouped.operation.reads::<EventSignal>() {
                    reads.events[value.get() as usize] += 1;
                }
            }
        }
        for output in &self.out.outputs {
            if let Input::Value(value) = output.value {
                reads.audio[value.get() as usize] += 1;
            }
        }
        reads
    }

    /// Copies the kept inputs of the `NodeCall` of group `index`, if it has one, just before the
    /// call.
    fn copy_inputs_still_read_of(&mut self, index: usize, reads: &ReadCounts) {
        let Some(at) = self.out.groups[index]
            .operations
            .iter()
            .position(|grouped| matches!(grouped.operation, Operation::Call(_)))
        else {
            return;
        };
        let Operation::Call(mut call) = self.out.groups[index].operations[at].operation.clone()
        else {
            unreachable!("found as a NodeCall");
        };
        let mut copies = Vec::new();
        for port in call.audio.in_place.iter_mut() {
            let value = port.input;
            if reads.audio[value.get() as usize] > 1
                || self.delays.audio_line_feeds.contains(&value)
            {
                let copy = self
                    .out
                    .add_audio_value(self.out.audio_widths[value.get() as usize]);
                copies.push(Operation::CopyAudio(ValueCopy {
                    input: Input::Value(value),
                    output: copy,
                }));
                port.input = copy;
            }
        }
        for port in call.events.in_place.iter_mut() {
            let value = port.input;
            if reads.events[value.get() as usize] > 1
                || self.delays.event_line_feeds.contains(&value)
            {
                let copy = self
                    .out
                    .add_event_value(self.out.event_rates[value.get() as usize]);
                copies.push(Operation::CopyEvents(ValueCopy {
                    input: Input::Value(value),
                    output: copy,
                }));
                port.input = copy;
            }
        }
        self.out.groups[index].operations[at].operation = Operation::Call(call);
        let copies = copies.into_iter().map(|operation| GroupOperation {
            operation,
            waits_for: Vec::new(),
        });
        self.out.groups[index].operations.splice(at..at, copies);
    }
}

/// The groups that read each value, by value id.
struct Readers {
    audio: Vec<BTreeSet<usize>>,
    events: Vec<BTreeSet<usize>>,
}

impl Readers {
    /// The number of groups that read the value `operation` makes, when it is a delay; else 0.
    fn delay_reader_count(&self, operation: &Operation) -> usize {
        match operation {
            Operation::DelayAudio(delay) => self.audio[delay.output.get() as usize].len(),
            Operation::DelayEvents(delay) => self.events[delay.output.get() as usize].len(),
            _ => 0,
        }
    }
}

/// The number of reads of each value, by value id.
struct ReadCounts {
    audio: Vec<usize>,
    events: Vec<usize>,
}

/// What tells two audio delays apart: the line and the length in frames.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct AudioDelayKey {
    line: AudioLineSource,
    length: usize,
}

/// An event line and the delay on it: the source, the length in frames, and the plans whose events
/// the delay carries. It tells delays apart: one is made for each.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct EventLine {
    from: Port<EventSource>,
    length: usize,
    generations: GenerationRange,
}

/// The groups a delay in `group` waits for: the group `feeder` that feeds its line, unless it is
/// the same group.
fn feeder_dependencies(feeder: usize, group: usize) -> Vec<usize> {
    if feeder == group {
        Vec::new()
    } else {
        vec![feeder]
    }
}
