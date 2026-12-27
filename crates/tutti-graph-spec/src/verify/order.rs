//! The second check: every read follows its write, every delay follows what feeds its line, and the
//! input of an in-place port is read by nothing after the call.

use super::AnyValueId;
use super::derive::{GraphFacts, output_port};
use super::{AnyLineSource, Dataflow, DelayKey, SignalChecks, VerifyError, source_value};
use crate::bit_matrix::BitMatrix;
use crate::plan::Draft;
use crate::program::{NodeCall, Operation, ValueId};
use crate::signal::{AudioLineSource, AudioSignal, EventSignal};
use crate::taskgraph::{OperationId, TaskId};
use crate::topology::Topology;
use crate::wire::{NodeKey, Port};
use std::collections::BTreeMap;
use tutti_graph_node::{EventSource, PortIndex, PortKind};

/// Which tasks each task leads to, by the edges of the task graph: one bit per pair.
pub(super) struct TaskReach {
    leads_to: BitMatrix,
}

impl TaskReach {
    /// The transitive closure of the task graph's edges, walked from the last task back: every edge
    /// leads to a later task.
    fn new(draft: &Draft) -> Self {
        let count = draft.tasks.len();
        let mut leads_to = BitMatrix::new(count, count);
        for index in (0..count).rev() {
            for &next in draft.tasks.successors(TaskId::from_position(index)) {
                leads_to.union_row(index, next.index());
                leads_to.insert(index, next.index());
            }
        }
        Self { leads_to }
    }

    fn leads_to(&self, from: TaskId, to: TaskId) -> bool {
        self.leads_to.contains(from.index(), to.index())
    }

    /// Whether `first` ends before `second` starts, on any number of threads: earlier in one task,
    /// or in a task that leads to the other's.
    pub(super) fn is_before(&self, first: OperationId, second: OperationId) -> bool {
        if first.task == second.task {
            first.index() < second.index()
        } else {
            self.leads_to(first.task, second.task)
        }
    }
}

pub(super) fn check(
    topology: &Topology,
    draft: &Draft,
    derived: &GraphFacts,
    dataflow: &Dataflow,
) -> Result<TaskReach, VerifyError> {
    let reach = TaskReach::new(draft);
    check_reads::<AudioSignal>(dataflow, &reach)?;
    check_reads::<EventSignal>(dataflow, &reach)?;
    let feeds = Feeds::new(topology, draft, derived, dataflow)?;
    check_audio_delays(dataflow, &feeds, &reach)?;
    check_event_delays(dataflow, &feeds, &reach)?;
    for (operation_id, operation) in draft.tasks.operations() {
        if let Operation::Call(call) = operation {
            check_in_place::<AudioSignal>(
                operation_id,
                call,
                dataflow,
                &feeds.audio_values,
                &reach,
            )?;
            check_in_place::<EventSignal>(
                operation_id,
                call,
                dataflow,
                &feeds.event_values,
                &reach,
            )?;
        }
    }
    Ok(reach)
}

/// Every audio delay runs after the operation that feeds its line.
fn check_audio_delays(
    dataflow: &Dataflow,
    feeds: &Feeds,
    reach: &TaskReach,
) -> Result<(), VerifyError> {
    for (&DelayKey { line, .. }, delay) in &dataflow.audio.delays {
        let feeder = feeds.audio[&line];
        check_delay(
            AnyLineSource::Audio(line),
            delay.operation_id,
            feeder,
            reach,
        )?;
    }
    Ok(())
}

/// Every event delay runs after the operation that feeds its line, or for a draining wire's delay,
/// is ordered with it either way.
///
/// An event line whose source the graph no longer has is fed by nothing: its draining wires deliver
/// what it holds. A draining wire's delay delivers only what earlier plans fed, so it needs only an
/// order with the feed.
fn check_event_delays(
    dataflow: &Dataflow,
    feeds: &Feeds,
    reach: &TaskReach,
) -> Result<(), VerifyError> {
    for (
        &DelayKey {
            line, generations, ..
        },
        delay,
    ) in &dataflow.events.delays
    {
        let feeder = feeds.events.get(&line).copied();
        if generations.end().is_none() {
            let feeder = feeder.expect("the line of a connected wire is fed by its source's call");
            check_delay(
                AnyLineSource::Event(line),
                delay.operation_id,
                feeder,
                reach,
            )?;
        } else if let Some(feeder) = feeder
            && !(reach.is_before(feeder, delay.operation_id)
                || reach.is_before(delay.operation_id, feeder))
        {
            return Err(VerifyError::DrainingDelayUnordered {
                line: AnyLineSource::Event(line),
                delay: delay.operation_id,
                feeder,
            });
        }
    }
    Ok(())
}

/// Every reader of a value runs after its writer.
fn check_reads<K: SignalChecks>(dataflow: &Dataflow, reach: &TaskReach) -> Result<(), VerifyError> {
    let access = &K::facts(dataflow).access;
    for (value, &writer) in access.writer.iter().enumerate() {
        for &reader in &access.readers[value] {
            if !reach.is_before(writer, reader) {
                return Err(VerifyError::ReadBeforeWrite {
                    value: AnyValueId::from(ValueId::<K>::from_position(value)),
                    writer,
                    reader,
                });
            }
        }
    }
    Ok(())
}

fn check_delay(
    line: AnyLineSource,
    delay: OperationId,
    feeder: OperationId,
    reach: &TaskReach,
) -> Result<(), VerifyError> {
    if reach.is_before(feeder, delay) {
        Ok(())
    } else {
        Err(VerifyError::DelayBeforeFeeder {
            line,
            delay,
            feeder,
        })
    }
}

/// What feeds each line: the operation, and the value it writes into the line.
struct Feeds {
    audio: BTreeMap<AudioLineSource, OperationId>,
    events: BTreeMap<Port<EventSource>, OperationId>,
    audio_values: BTreeMap<ValueId<AudioSignal>, AnyLineSource>,
    event_values: BTreeMap<ValueId<EventSignal>, AnyLineSource>,
}

impl Feeds {
    /// The feeds of the lines the graph needs: a source's line is fed by its node's call, an
    /// output's line by the sum of its wires.
    fn new(
        topology: &Topology,
        draft: &Draft,
        derived: &GraphFacts,
        dataflow: &Dataflow,
    ) -> Result<Self, VerifyError> {
        let mut feeds = Self {
            audio: BTreeMap::new(),
            events: BTreeMap::new(),
            audio_values: BTreeMap::new(),
            event_values: BTreeMap::new(),
        };
        for line in derived.audio.lines.iter() {
            let feed = audio_feed(topology, draft, dataflow, line.source)?;
            feeds.audio.insert(line.source, feed.operation_id);
            feeds
                .audio_values
                .insert(feed.value, AnyLineSource::Audio(line.source));
        }
        for line in derived.events.lines.iter() {
            let Some(feed) = event_feed(draft, dataflow, line.source) else {
                continue;
            };
            feeds.events.insert(line.source, feed.operation_id);
            feeds
                .event_values
                .insert(feed.value, AnyLineSource::Event(line.source));
        }
        Ok(feeds)
    }
}

/// The operation that feeds a line, and the value it writes into it.
struct Feed<K> {
    operation_id: OperationId,
    value: ValueId<K>,
}

/// The feed of the audio line `source`: a source port's value is written by its node's call, an
/// output's by the sum of its wires.
fn audio_feed(
    topology: &Topology,
    draft: &Draft,
    dataflow: &Dataflow,
    source: AudioLineSource,
) -> Result<Feed<AudioSignal>, VerifyError> {
    match source {
        AudioLineSource::Source(port) => {
            let (operation_id, call) = call(draft, dataflow, port.node);
            let value = source_value(&call.audio, port.index)
                .expect("the well-formedness check counted the ports");
            Ok(Feed {
                operation_id,
                value,
            })
        }
        AudioLineSource::Output(output) => {
            let sink: Port<tutti_graph_node::AudioSink> = output_port(topology, output).to_end();
            let operation_id = *dataflow
                .audio
                .sums
                .get(&sink)
                .ok_or_else(|| missing_output_sum(topology, output))?;
            match draft.tasks.operation(operation_id) {
                Some(Operation::SumAudio(sum)) => Ok(Feed {
                    operation_id,
                    value: sum.output,
                }),
                _ => unreachable!("audio sums names a SumAudio"),
            }
        }
    }
}

/// The feed of the event line `source`, or `None` when its node has no call or the call has no such
/// port: the line is fed by nothing.
fn event_feed(
    draft: &Draft,
    dataflow: &Dataflow,
    source: Port<EventSource>,
) -> Option<Feed<EventSignal>> {
    if !dataflow.call_operations.contains_key(&source.node) {
        return None;
    }
    let (operation_id, call) = call(draft, dataflow, source.node);
    let value = source_value(&call.events, source.index)?;
    Some(Feed {
        operation_id,
        value,
    })
}

/// The node call of `node`, and its operation.
fn call<'a>(draft: &'a Draft, dataflow: &Dataflow, node: NodeKey) -> (OperationId, &'a NodeCall) {
    let operation_id = dataflow.call_operations[&node];
    match draft.tasks.operation(operation_id) {
        Some(Operation::Call(call)) => (operation_id, call),
        _ => unreachable!("call_operations names a NodeCall"),
    }
}

/// The input of every in-place port of `call` is read by nothing after the call: not by another
/// operation that may run later, not twice by the call, not by an output, and not as a line's feed.
fn check_in_place<K: SignalChecks>(
    operation_id: OperationId,
    call: &NodeCall,
    dataflow: &Dataflow,
    feeds: &BTreeMap<ValueId<K>, AnyLineSource>,
    reach: &TaskReach,
) -> Result<(), VerifyError> {
    for port in crate::signal::in_place::<K>(call) {
        let value = port.input;
        check_not_read_after(operation_id, value, dataflow, reach)?;
        if let Some(&line) = feeds.get(&value) {
            return Err(VerifyError::InPlaceOnLine {
                operation_id,
                value: AnyValueId::from(value),
                line,
            });
        }
        if K::SIGNAL == crate::signal::Signal::Audio
            && dataflow
                .output_values
                .iter()
                .any(|output| output.get() == value.get())
        {
            return Err(VerifyError::InPlaceOnOutput {
                operation_id,
                value: ValueId::new(value.get()),
            });
        }
    }
    Ok(())
}

/// No operation reads `value`, the input of the call `at`, after the call: no other reader may run
/// at or after it, and the call itself reads it once.
fn check_not_read_after<K: SignalChecks>(
    operation_id: OperationId,
    value: ValueId<K>,
    dataflow: &Dataflow,
    reach: &TaskReach,
) -> Result<(), VerifyError> {
    let mut reads_by_call = 0;
    for &reader in K::facts(dataflow).access.readers_of(value) {
        reads_by_call += usize::from(reader == operation_id);
        let still_read = if reader == operation_id {
            reads_by_call > 1
        } else {
            !reach.is_before(reader, operation_id)
        };
        if still_read {
            return Err(VerifyError::InPlaceInputStillRead {
                operation_id,
                value: AnyValueId::from(value),
                reader,
            });
        }
    }
    Ok(())
}

/// The error for an output whose line is its sum, and which has no sum.
fn missing_output_sum(topology: &Topology, output: NodeKey) -> VerifyError {
    let port = output_port(topology, output);
    VerifyError::MissingSum {
        node: output,
        port_kind: PortKind::AudioInput,
        position: port.index.position(),
    }
}
