//! Check 1: ids, writers, the processes, the output list, sizes, delay sites and the task count.

use super::{DraftIndex, VerifyError};
use crate::graph::Graph;
use crate::plan::{Buffers, Draft};
use crate::program::TaskId;
use crate::program::{Delay, DelaySite, Operation, OperationId, Sum, ValueId};
use crate::signal::{AudioSignal, EventSignal, Signal, SignalKind};
use crate::wire::{NodeKey, Wire};
use std::collections::BTreeMap;
use tutti_buffers::ChannelCount;
use tutti_graph_node::{Declaration, EventCapacity, PortKind};

/// The signal and the id of a value, as the lists of accesses hold them.
type Access = (Signal, u32);

fn access<K: SignalKind>(id: ValueId<K>) -> Access {
    (K::SIGNAL, id.get())
}

fn task_id(index: usize) -> TaskId {
    TaskId::new(u32::try_from(index).unwrap_or(u32::MAX))
}

/// Pushes the values `op` reads and writes.
fn accesses(op: &Operation, reads: &mut Vec<Access>, writes: &mut Vec<Access>) {
    match op {
        Operation::Process(p) => {
            reads.extend(p.audio.inputs.iter().flatten().map(|v| access(*v)));
            reads.extend(p.events.inputs.iter().flatten().map(|v| access(*v)));
            writes.extend(p.audio.outputs.iter().map(|v| access(*v)));
            writes.extend(p.events.outputs.iter().map(|v| access(*v)));
        }
        Operation::SumAudio(s) => {
            reads.extend(s.inputs.iter().map(|v| access(*v)));
            writes.push(access(s.output));
        }
        Operation::SumEvents(s) => {
            reads.extend(s.inputs.iter().map(|v| access(*v)));
            writes.push(access(s.output));
        }
        Operation::DelayAudio(d) => {
            reads.push(access(d.input));
            writes.push(access(d.output));
        }
        Operation::DelayEvents(d) => {
            reads.push(access(d.input));
            writes.push(access(d.output));
        }
    }
}

/// Check 1: ids, writers, the processes, the output list, sizes, delay sites and the task count of
/// the stages.
pub(super) fn check_form(graph: &Graph, draft: &Draft) -> Result<DraftIndex, VerifyError> {
    let program = &draft.program;
    let stage_of = stage_of_tasks(draft)?;

    if !program
        .output_values
        .iter()
        .map(|o| o.0)
        .eq(graph.outputs().map(|(key, _)| key))
    {
        return Err(VerifyError::OutputKeyMismatch);
    }

    let silence_width = draft.silence_width.count();
    check_buffers(&program.audio_widths, &draft.audio)?;
    check_buffers(&program.event_capacities, &draft.events)?;

    let audio_values = program.audio_widths.len();
    let total = audio_values + program.event_capacities.len();
    let mut draft_index = DraftIndex {
        stage_of,
        stages: draft.stages.num_stages(),
        audio_values,
        writer: Vec::new(),
        reads: Vec::new(),
        output_values: Vec::new(),
    };
    let mut writer: Vec<Option<OperationId>> = vec![None; total];
    // Each node of the graph, with its declaration and the op that processes it so far.
    let mut processed: BTreeMap<NodeKey, (&Declaration, Option<OperationId>)> = graph
        .nodes()
        .map(|(key, declaration)| (key, (declaration, None)))
        .collect();
    // The delay op at each site so far.
    let mut sites: BTreeMap<DelaySite, OperationId> = BTreeMap::new();
    let (mut reads, mut writes) = (Vec::new(), Vec::new());

    for (t, task) in program.tasks.iter().enumerate() {
        for (i, op) in task.operations.iter().enumerate() {
            let at = OperationId {
                task: task_id(t),
                index: i,
            };
            reads.clear();
            writes.clear();
            accesses(op, &mut reads, &mut writes);
            for &(signal, value) in reads.iter().chain(&writes) {
                let len = match signal {
                    Signal::Audio => program.audio_widths.len(),
                    Signal::Event => program.event_capacities.len(),
                };
                if value as usize >= len {
                    return Err(VerifyError::UnknownValue { at, signal, value });
                }
            }
            for &(signal, value) in &reads {
                draft_index
                    .reads
                    .push((draft_index.index(signal, value), at));
            }
            for &(signal, value) in &writes {
                let slot = &mut writer[draft_index.index(signal, value)];
                if let Some(first) = *slot {
                    return Err(VerifyError::DuplicateWriter {
                        signal,
                        value,
                        first,
                        second: at,
                    });
                }
                *slot = Some(at);
            }
            match op {
                Operation::Process(p) => {
                    let node = p.node;
                    let Some((declaration, seen)) = processed.get_mut(&node) else {
                        return Err(VerifyError::UnknownNode { at, node });
                    };
                    let declaration = *declaration;
                    if let Some(first) = seen.replace(at) {
                        return Err(VerifyError::DuplicateProcess {
                            node,
                            first,
                            second: at,
                        });
                    }
                    check_process(program, declaration, p, node, at, silence_width)?;
                }
                Operation::SumAudio(s) => check_sum(&program.audio_widths, s, at)?,
                Operation::SumEvents(s) => check_sum_events(&program.event_capacities, s, at)?,
                Operation::DelayAudio(d) => {
                    let known = audio_site_exists(graph, d.site);
                    check_delay(&program.audio_widths, d, at, known, &mut sites)?;
                }
                Operation::DelayEvents(d) => {
                    let known = event_site_exists(graph, d.site);
                    check_delay(&program.event_capacities, d, at, known, &mut sites)?;
                }
            }
        }
    }

    if let Some((&node, _)) = processed.iter().find(|(_, (_, op))| op.is_none()) {
        return Err(VerifyError::MissingProcess { node });
    }

    for ((key, input), (_, declaration)) in program.output_values.iter().zip(graph.outputs()) {
        let expected = declaration
            .audio_inputs()
            .iter()
            .next()
            .map_or(0, |(_, map)| map.channels().count());
        match input {
            None => {
                if silence_width < expected {
                    return Err(VerifyError::OutputBufferSize {
                        output: *key,
                        expected,
                        found: silence_width,
                    });
                }
            }
            Some(v) => {
                let Some(found) = program.audio_widths.get(v.get() as usize) else {
                    return Err(VerifyError::UnknownOutputValue {
                        output: *key,
                        value: v.get(),
                    });
                };
                if found.count() != expected {
                    return Err(VerifyError::OutputBufferSize {
                        output: *key,
                        expected,
                        found: found.count(),
                    });
                }
                draft_index
                    .output_values
                    .push(draft_index.index(Signal::Audio, v.get()));
            }
        }
    }

    let mut resolved = Vec::with_capacity(total);
    for (index, slot) in writer.iter().enumerate() {
        match slot {
            Some(at) => resolved.push(*at),
            None => {
                let (signal, value) = draft_index.value(index);
                return Err(VerifyError::MissingWriter { signal, value });
            }
        }
    }
    draft_index.writer = resolved;
    Ok(draft_index)
}

/// The stage of each task, or the error if the stages count a different number of tasks than the
/// program holds. The tasks are listed in the order they run, so the stage ends say which stage
/// each belongs to.
fn stage_of_tasks(draft: &Draft) -> Result<Vec<usize>, VerifyError> {
    let (tasks, stages) = (draft.program.tasks.len(), draft.stages.num_tasks());
    if tasks != stages {
        return Err(VerifyError::TaskCount { tasks, stages });
    }
    let mut stage_of = vec![0; tasks];
    for stage in 0..draft.stages.num_stages() {
        if let Some(group) = draft.stages.tasks_in_stage(stage) {
            stage_of[group].fill(stage);
        }
    }
    Ok(stage_of)
}

/// The size of `value` as a number, or zero past the last value.
fn count_of<K: SignalKind>(sizes: &[K::BufferSize], value: ValueId<K>) -> usize {
    sizes
        .get(value.get() as usize)
        .map_or(0, |s| K::buffer_size_to_usize(*s))
}

/// Checks that the buffers map each value to a buffer of the value's size.
fn check_buffers<K: SignalKind>(
    sizes: &[K::BufferSize],
    buffers: &Buffers<K>,
) -> Result<(), VerifyError> {
    let signal = K::SIGNAL;
    if buffers.buffer_of_value.len() != sizes.len() {
        return Err(VerifyError::ValueBufferCount {
            signal,
            values: sizes.len(),
            buffer_entries: buffers.buffer_of_value.len(),
        });
    }
    for (id, (buffer, size)) in buffers.buffer_of_value.iter().zip(sizes).enumerate() {
        let value = u32::try_from(id).unwrap_or(u32::MAX);
        let Some(found) = buffers.buffer_sizes.get(buffer.get() as usize) else {
            return Err(VerifyError::UnknownBuffer {
                signal,
                value,
                buffer: buffer.get(),
            });
        };
        if found != size {
            return Err(VerifyError::BufferSize {
                signal,
                value,
                buffer: buffer.get(),
                expected: K::buffer_size_to_usize(*size),
                found: K::buffer_size_to_usize(*found),
            });
        }
    }
    Ok(())
}

/// Whether `site` is an audio wire of the `Graph`, or an audio input port of one of its outputs.
fn audio_site_exists(graph: &Graph, site: DelaySite) -> bool {
    match site {
        DelaySite::Wire(wire) => matches!(wire, Wire::Audio { .. }) && graph.contains_wire(wire),
        DelaySite::Output(port) => graph
            .declaration(port.node)
            .filter(|_| graph.is_output(port.node))
            .is_some_and(|d| d.audio_inputs().get(port.index).is_some()),
    }
}

/// Whether `site` is an event wire of the `Graph`. An output has no event port.
fn event_site_exists(graph: &Graph, site: DelaySite) -> bool {
    match site {
        DelaySite::Wire(wire) => matches!(wire, Wire::Event { .. }) && graph.contains_wire(wire),
        DelaySite::Output(_) => false,
    }
}

/// Checks a `Process` against its node's declaration.
fn check_process(
    program: &crate::program::Program,
    declaration: &Declaration,
    p: &crate::program::Process,
    node: NodeKey,
    at: OperationId,
    silence_width: usize,
) -> Result<(), VerifyError> {
    let counts = [
        (
            PortKind::AudioInput,
            declaration.audio_inputs().len(),
            p.audio.inputs.len(),
        ),
        (
            PortKind::AudioOutput,
            declaration.audio_outputs().len(),
            p.audio.outputs.len(),
        ),
        (
            PortKind::EventInput,
            declaration.event_inputs().len(),
            p.events.inputs.len(),
        ),
        (
            PortKind::EventOutput,
            declaration.event_outputs().len(),
            p.events.outputs.len(),
        ),
    ];
    for (kind, expected, found) in counts {
        if expected != found {
            return Err(VerifyError::ProcessPortCount {
                at,
                node,
                port_kind: kind,
                expected,
                found,
            });
        }
    }
    for (position, ((_, map), input)) in declaration
        .audio_inputs()
        .iter()
        .zip(&p.audio.inputs)
        .enumerate()
    {
        let expected = map.channels().count();
        match input {
            None if silence_width < expected => {
                return Err(VerifyError::SilenceWidth {
                    at,
                    node,
                    position,
                    expected,
                    silence_width,
                });
            }
            Some(v) => {
                let found = count_of::<AudioSignal>(&program.audio_widths, *v);
                if found != expected {
                    return Err(VerifyError::ProcessPortBufferSize {
                        at,
                        node,
                        port_kind: PortKind::AudioInput,
                        position,
                        expected,
                        found,
                    });
                }
            }
            None => {}
        }
    }
    for (position, ((_, map), value)) in declaration
        .audio_outputs()
        .iter()
        .zip(&p.audio.outputs)
        .enumerate()
    {
        let expected = map.channels().count();
        let found = count_of::<AudioSignal>(&program.audio_widths, *value);
        if found != expected {
            return Err(VerifyError::ProcessPortBufferSize {
                at,
                node,
                port_kind: PortKind::AudioOutput,
                position,
                expected,
                found,
            });
        }
    }
    for (position, ((_, capacity), value)) in declaration
        .event_outputs()
        .iter()
        .zip(&p.events.outputs)
        .enumerate()
    {
        let expected = capacity.get();
        let found = count_of::<EventSignal>(&program.event_capacities, *value);
        if found != expected {
            return Err(VerifyError::ProcessPortBufferSize {
                at,
                node,
                port_kind: PortKind::EventOutput,
                position,
                expected,
                found,
            });
        }
    }
    Ok(())
}

/// Checks that an audio sum's inputs and result have one width.
fn check_sum(
    sizes: &[ChannelCount],
    sum: &Sum<AudioSignal>,
    at: OperationId,
) -> Result<(), VerifyError> {
    let expected = count_of::<AudioSignal>(sizes, sum.output);
    for input in &sum.inputs {
        let found = count_of::<AudioSignal>(sizes, *input);
        if found != expected {
            return Err(VerifyError::OperationBufferSize {
                at,
                signal: Signal::Audio,
                expected,
                found,
            });
        }
    }
    Ok(())
}

/// Checks that an event sum holds the sum of its inputs' capacities, and that the sum is a
/// capacity.
fn check_sum_events(
    sizes: &[EventCapacity],
    sum: &Sum<EventSignal>,
    at: OperationId,
) -> Result<(), VerifyError> {
    let total = sum.inputs.iter().try_fold(0usize, |total, input| {
        total.checked_add(count_of::<EventSignal>(sizes, *input))
    });
    let expected = match total {
        Some(total) if total <= EventCapacity::MAX.get() => total,
        Some(total_events) => return Err(VerifyError::EventSumCapacity { at, total_events }),
        None => {
            return Err(VerifyError::EventSumCapacity {
                at,
                total_events: usize::MAX,
            });
        }
    };
    let found = count_of::<EventSignal>(sizes, sum.output);
    if found == expected {
        Ok(())
    } else {
        Err(VerifyError::OperationBufferSize {
            at,
            signal: Signal::Event,
            expected,
            found,
        })
    }
}

/// Checks that a delay op is at a site of the `Graph` that no other delay op names, and moves a
/// value into one of its own size. `known` says whether the site is a
/// site of the op's signal in the `Graph`.
fn check_delay<K: SignalKind>(
    sizes: &[K::BufferSize],
    delay: &Delay<K>,
    at: OperationId,
    known: bool,
    sites: &mut BTreeMap<DelaySite, OperationId>,
) -> Result<(), VerifyError> {
    if !known {
        return Err(VerifyError::UnknownDelaySite { at });
    }
    if let Some(first) = sites.insert(delay.site, at) {
        return Err(VerifyError::DuplicateDelaySite {
            site: delay.site,
            first,
            second: at,
        });
    }
    let expected = count_of(sizes, delay.input);
    let found = count_of(sizes, delay.output);
    if found == expected {
        Ok(())
    } else {
        Err(VerifyError::OperationBufferSize {
            at,
            signal: K::SIGNAL,
            expected,
            found,
        })
    }
}
