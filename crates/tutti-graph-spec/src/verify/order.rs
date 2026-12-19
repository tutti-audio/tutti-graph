//! The second check: every read follows its write, every delay follows what feeds its line, and the
//! input of an in-place port is read by nothing after the call.

use super::AnyValueId;
use super::derive::{Derived, output_port};
use super::{AnyLineSource, Dataflow, PerSignal, VerifyError, id_number, source_value};
use crate::plan::Draft;
use crate::program::{NodeCall, Operation, ValueId};
use crate::signal::{AudioLineSource, AudioSignal, EventSignal};
use crate::taskgraph::{OperationId, TaskId};
use crate::topology::Topology;
use crate::wire::{NodeKey, Port};
use std::collections::BTreeMap;
use tutti_graph_node::{EventSource, PortIndex, PortKind};

/// Which tasks each task leads to, by the edges of the task graph: one bit per pair.
pub(super) struct Reach {
    words_per_row: usize,
    bits: Vec<u64>,
}

impl Reach {
    /// The transitive closure of the task graph's edges, walked from the last task back: every edge
    /// leads to a later task.
    fn new(draft: &Draft) -> Self {
        let count = draft.tasks.len();
        let words_per_row = count.div_ceil(64);
        let mut bits = vec![0u64; count * words_per_row];
        for index in (0..count).rev() {
            let row = index * words_per_row;
            for &next in draft.tasks.successors(TaskId::new(id_number(index))) {
                let other = next.index() * words_per_row;
                for word in 0..words_per_row {
                    bits[row + word] |= bits[other + word];
                }
                bits[row + next.index() / 64] |= 1 << (next.index() % 64);
            }
        }
        Self {
            words_per_row,
            bits,
        }
    }

    fn leads_to(&self, from: TaskId, to: TaskId) -> bool {
        let word = from.index() * self.words_per_row + to.index() / 64;
        self.bits[word] >> (to.index() % 64) & 1 == 1
    }

    /// Whether `first` ends before `second` starts, on any number of threads: earlier in one task, or
    /// in a task that leads to the other's.
    pub(super) fn before(&self, first: OperationId, second: OperationId) -> bool {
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
    derived: &Derived,
    dataflow: &Dataflow,
) -> Result<Reach, VerifyError> {
    let reach = Reach::new(draft);
    check_reads::<AudioSignal>(dataflow, &reach)?;
    check_reads::<EventSignal>(dataflow, &reach)?;
    let feeds = Feeds::new(topology, draft, derived, dataflow)?;
    check_audio_taps(dataflow, &feeds, &reach)?;
    check_event_taps(dataflow, &feeds, &reach)?;
    for (at, operation) in draft.tasks.operations() {
        if let Operation::Call(process) = operation {
            check_in_place::<AudioSignal>(at, process, dataflow, &feeds.audio_values, &reach)?;
            check_in_place::<EventSignal>(at, process, dataflow, &feeds.event_values, &reach)?;
        }
    }
    Ok(reach)
}

/// Every audio delay runs after the operation that feeds its line.
fn check_audio_taps(dataflow: &Dataflow, feeds: &Feeds, reach: &Reach) -> Result<(), VerifyError> {
    for (&(line, _, ()), tap) in &dataflow.audio_taps {
        let feeder = feeds.audio[&line];
        check_tap(AnyLineSource::Audio(line), tap.at, feeder, reach)?;
    }
    Ok(())
}

/// Every event delay runs after the operation that feeds its line, or for a draining wire's delay,
/// is ordered with it either way.
///
/// An event line whose source the graph no longer has is fed by nothing: its draining wires deliver
/// what it holds. A draining wire's delay delivers only what earlier plans fed, so it needs only an
/// order with the feed.
fn check_event_taps(dataflow: &Dataflow, feeds: &Feeds, reach: &Reach) -> Result<(), VerifyError> {
    for (&(line, _, generations), tap) in &dataflow.event_taps {
        let feeder = feeds.events.get(&line).copied();
        if generations.end().is_none() {
            let feeder = feeder.expect("the line of a connected wire is fed by its source's call");
            check_tap(AnyLineSource::Event(line), tap.at, feeder, reach)?;
        } else if let Some(feeder) = feeder
            && !(reach.before(feeder, tap.at) || reach.before(tap.at, feeder))
        {
            return Err(VerifyError::DrainingTapUnordered {
                line: AnyLineSource::Event(line),
                tap: tap.at,
                feeder,
            });
        }
    }
    Ok(())
}

/// Every reader of a value runs after its writer.
fn check_reads<K: PerSignal>(dataflow: &Dataflow, reach: &Reach) -> Result<(), VerifyError> {
    let access = K::access(dataflow);
    for (value, &writer) in access.writer.iter().enumerate() {
        for &reader in &access.readers[value] {
            if !reach.before(writer, reader) {
                return Err(VerifyError::ReadBeforeWrite {
                    value: AnyValueId::from(ValueId::<K>::new(id_number(value))),
                    writer,
                    reader,
                });
            }
        }
    }
    Ok(())
}

fn check_tap(
    line: AnyLineSource,
    tap: OperationId,
    feeder: OperationId,
    reach: &Reach,
) -> Result<(), VerifyError> {
    if reach.before(feeder, tap) {
        Ok(())
    } else {
        Err(VerifyError::TapBeforeFeeder { line, tap, feeder })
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
    /// The feeds of the lines the graph needs: a source's line is fed by its node's call, an output's
    /// line by the sum of its wires.
    fn new(
        topology: &Topology,
        draft: &Draft,
        derived: &Derived,
        dataflow: &Dataflow,
    ) -> Result<Self, VerifyError> {
        let mut feeds = Self {
            audio: BTreeMap::new(),
            events: BTreeMap::new(),
            audio_values: BTreeMap::new(),
            event_values: BTreeMap::new(),
        };
        for line in derived.audio_lines.iter() {
            let feed = audio_feed(topology, draft, dataflow, line.source)?;
            feeds.audio.insert(line.source, feed.at);
            feeds
                .audio_values
                .insert(feed.value, AnyLineSource::Audio(line.source));
        }
        for line in derived.event_lines.iter() {
            let Some(feed) = event_feed(draft, dataflow, line.source) else {
                continue;
            };
            feeds.events.insert(line.source, feed.at);
            feeds
                .event_values
                .insert(feed.value, AnyLineSource::Event(line.source));
        }
        Ok(feeds)
    }
}

/// The operation that feeds a line, and the value it writes into it.
struct Feed<K> {
    at: OperationId,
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
            let (at, process) = process(draft, dataflow, port.node);
            let value =
                source_value(&process.audio, port.index).expect("the form check counted the ports");
            Ok(Feed { at, value })
        }
        AudioLineSource::Output(output) => {
            let sink: Port<tutti_graph_node::AudioSink> = output_port(topology, output).end();
            let at = *dataflow
                .audio_sums
                .get(&sink)
                .ok_or_else(|| missing_output_sum(topology, output))?;
            match draft.tasks.operation(at) {
                Some(Operation::SumAudio(sum)) => Ok(Feed {
                    at,
                    value: sum.output,
                }),
                _ => unreachable!("audio_sums names a SumAudio"),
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
    if !dataflow.process_of.contains_key(&source.node) {
        return None;
    }
    let (at, process) = process(draft, dataflow, source.node);
    let value = source_value(&process.events, source.index)?;
    Some(Feed { at, value })
}

/// The process that calls `node`.
fn process<'a>(
    draft: &'a Draft,
    dataflow: &Dataflow,
    node: NodeKey,
) -> (OperationId, &'a NodeCall) {
    let at = dataflow.process_of[&node];
    match draft.tasks.operation(at) {
        Some(Operation::Call(process)) => (at, process),
        _ => unreachable!("process_of names a NodeCall"),
    }
}

/// The input of every in-place port of `process` is read by nothing after the call: not by another
/// operation that may run later, not twice by the call, not by an output, and not as a line's feed.
fn check_in_place<K: PerSignal>(
    at: OperationId,
    process: &NodeCall,
    dataflow: &Dataflow,
    feeds: &BTreeMap<ValueId<K>, AnyLineSource>,
    reach: &Reach,
) -> Result<(), VerifyError> {
    for port in crate::signal::in_place::<K>(process) {
        let value = port.input;
        check_not_read_after(at, value, dataflow, reach)?;
        if let Some(&line) = feeds.get(&value) {
            return Err(VerifyError::InPlaceOnLine {
                at,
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
                at,
                value: ValueId::new(value.get()),
            });
        }
    }
    Ok(())
}

/// No operation reads `value`, the input of the call `at`, after the call: no other reader may run
/// at or after it, and the call itself reads it once.
fn check_not_read_after<K: PerSignal>(
    at: OperationId,
    value: ValueId<K>,
    dataflow: &Dataflow,
    reach: &Reach,
) -> Result<(), VerifyError> {
    let mut reads_by_call = 0;
    for &reader in K::access(dataflow).readers_of(value) {
        reads_by_call += usize::from(reader == at);
        let still_read = if reader == at {
            reads_by_call > 1
        } else {
            !reach.before(reader, at)
        };
        if still_read {
            return Err(VerifyError::InPlaceInputStillRead {
                at,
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
