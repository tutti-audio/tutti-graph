//! Check 1: ids, writers, the processes, the output list, sizes, the delay sites and the schedule's task count.

use super::{Facts, VerifyError};
use crate::graph::{Graph, MAX_LATENCY};
use crate::kind::{Audio, Event, Kind, ValueKind};
use crate::plan::{Buffers, Draft};
use crate::program::{Delay, DelaySite, Op, OpId, Sum, ValueId};
use crate::wire::{NodeKey, Wire};
use std::collections::BTreeMap;
use tutti_buffers::ChannelCount;
use tutti_graph_node::{Declaration, EventCapacity, PortKind};
use tutti_graph_pool::TaskId;

/// The kind and the id of a value, as the lists of accesses hold them.
type Access = (ValueKind, u32);

fn access<K: Kind>(id: ValueId<K>) -> Access {
    (K::KIND, id.get())
}

fn task_id(index: usize) -> TaskId {
    TaskId::new(u32::try_from(index).unwrap_or(u32::MAX))
}

/// Pushes the values `op` reads and writes.
fn accesses(op: &Op, reads: &mut Vec<Access>, writes: &mut Vec<Access>) {
    match op {
        Op::Process(p) => {
            reads.extend(p.audio.inputs.iter().flatten().map(|v| access(*v)));
            reads.extend(p.events.inputs.iter().flatten().map(|v| access(*v)));
            writes.extend(p.audio.outputs.iter().map(|v| access(*v)));
            writes.extend(p.events.outputs.iter().map(|v| access(*v)));
        }
        Op::SumAudio(s) => {
            reads.extend(s.inputs.iter().map(|v| access(*v)));
            writes.push(access(s.output));
        }
        Op::SumEvents(s) => {
            reads.extend(s.inputs.iter().map(|v| access(*v)));
            writes.push(access(s.output));
        }
        Op::DelayAudio(d) => {
            reads.push(access(d.input));
            writes.push(access(d.output));
        }
        Op::DelayEvents(d) => {
            reads.push(access(d.input));
            writes.push(access(d.output));
        }
    }
}

/// Check 1: ids, writers, the processes, the output list, sizes and the task count of the stages.
pub(super) fn well_formed(graph: &Graph, draft: &Draft) -> Result<Facts, VerifyError> {
    let program = &draft.program;
    let stage_of = stage_of_tasks(draft)?;

    if !program
        .outputs
        .iter()
        .map(|o| o.0)
        .eq(graph.outputs().map(|(key, _)| key))
    {
        return Err(VerifyError::OutputKeys);
    }

    let idle_audio = draft.idle.count();
    check_buffers(&program.audio, &draft.audio)?;
    check_buffers(&program.events, &draft.events)?;

    let audio_values = program.audio.len();
    let total = audio_values + program.events.len();
    let mut facts = Facts {
        stage_of,
        stages: draft.stages.num_stages(),
        audio_values,
        writer: Vec::new(),
        reads: Vec::new(),
        output_values: Vec::new(),
    };
    let mut writer: Vec<Option<OpId>> = vec![None; total];
    // Each node of the graph, with its declaration and the op that processes it so far.
    let mut processed: BTreeMap<NodeKey, (&Declaration, Option<OpId>)> = graph
        .nodes()
        .map(|(key, declaration)| (key, (declaration, None)))
        .collect();
    // The delay op at each site so far.
    let mut sites: BTreeMap<DelaySite, OpId> = BTreeMap::new();
    let (mut reads, mut writes) = (Vec::new(), Vec::new());

    for (t, task) in program.tasks.iter().enumerate() {
        for (i, op) in task.ops.iter().enumerate() {
            let at = OpId {
                task: task_id(t),
                index: i,
            };
            reads.clear();
            writes.clear();
            accesses(op, &mut reads, &mut writes);
            for &(kind, value) in reads.iter().chain(&writes) {
                let len = match kind {
                    ValueKind::Audio => program.audio.len(),
                    ValueKind::Event => program.events.len(),
                };
                if value as usize >= len {
                    return Err(VerifyError::UnknownValue { at, kind, value });
                }
            }
            for &(kind, value) in &reads {
                facts.reads.push((facts.index(kind, value), at));
            }
            for &(kind, value) in &writes {
                let slot = &mut writer[facts.index(kind, value)];
                if let Some(first) = *slot {
                    return Err(VerifyError::DuplicateWriter {
                        kind,
                        value,
                        first,
                        second: at,
                    });
                }
                *slot = Some(at);
            }
            match op {
                Op::Process(p) => {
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
                    check_process(program, declaration, p, node, at, idle_audio)?;
                }
                Op::SumAudio(s) => check_sum(&program.audio, s, at)?,
                Op::SumEvents(s) => check_sum_events(&program.events, s, at)?,
                Op::DelayAudio(d) => {
                    let known = audio_site_exists(graph, d.site);
                    check_delay(&program.audio, d, at, known, &mut sites)?;
                }
                Op::DelayEvents(d) => {
                    let known = event_site_exists(graph, d.site);
                    check_delay(&program.events, d, at, known, &mut sites)?;
                }
            }
        }
    }

    if let Some((&node, _)) = processed.iter().find(|(_, (_, op))| op.is_none()) {
        return Err(VerifyError::MissingProcess { node });
    }

    for ((key, input), (_, declaration)) in program.outputs.iter().zip(graph.outputs()) {
        let expected = declaration
            .audio_inputs()
            .iter()
            .next()
            .map_or(0, |(_, map)| map.channels().count());
        match input {
            None => {
                if idle_audio < expected {
                    return Err(VerifyError::OutputSize {
                        output: *key,
                        expected,
                        found: idle_audio,
                    });
                }
            }
            Some(v) => {
                let Some(found) = program.audio.get(v.get() as usize) else {
                    return Err(VerifyError::OutputValue {
                        output: *key,
                        value: v.get(),
                    });
                };
                if found.count() != expected {
                    return Err(VerifyError::OutputSize {
                        output: *key,
                        expected,
                        found: found.count(),
                    });
                }
                facts
                    .output_values
                    .push(facts.index(ValueKind::Audio, v.get()));
            }
        }
    }

    let mut resolved = Vec::with_capacity(total);
    for (index, slot) in writer.iter().enumerate() {
        match slot {
            Some(at) => resolved.push(*at),
            None => {
                let (kind, value) = facts.value(index);
                return Err(VerifyError::MissingWriter { kind, value });
            }
        }
    }
    facts.writer = resolved;
    Ok(facts)
}

/// The stage of each task, or the error if the stages count a different number of tasks than the
/// program holds. The tasks are listed in the order they run, so the stage ends say which stage
/// each belongs to.
fn stage_of_tasks(draft: &Draft) -> Result<Vec<usize>, VerifyError> {
    let (tasks, stages) = (draft.program.tasks.len(), draft.stages.len());
    if tasks != stages {
        return Err(VerifyError::TaskCount { tasks, stages });
    }
    let mut stage_of = vec![0; tasks];
    for stage in 0..draft.stages.num_stages() {
        if let Some(group) = draft.stages.stage(stage) {
            stage_of[group].fill(stage);
        }
    }
    Ok(stage_of)
}

/// The size of `value` as a number, or zero past the last value.
fn count_of<K: Kind>(sizes: &[K::Size], value: ValueId<K>) -> usize {
    sizes.get(value.get() as usize).map_or(0, |s| K::count(*s))
}

/// Checks that the buffers map each value to a buffer of the value's size.
fn check_buffers<K: Kind>(sizes: &[K::Size], buffers: &Buffers<K>) -> Result<(), VerifyError> {
    let kind = K::KIND;
    if buffers.of_value.len() != sizes.len() {
        return Err(VerifyError::ValueCount {
            kind,
            values: sizes.len(),
            mapped: buffers.of_value.len(),
        });
    }
    for (id, (buffer, size)) in buffers.of_value.iter().zip(sizes).enumerate() {
        let value = u32::try_from(id).unwrap_or(u32::MAX);
        let Some(found) = buffers.sizes.get(buffer.get() as usize) else {
            return Err(VerifyError::UnknownBuffer {
                kind,
                value,
                buffer: buffer.get(),
            });
        };
        if found != size {
            return Err(VerifyError::BufferSize {
                kind,
                value,
                buffer: buffer.get(),
                expected: K::count(*size),
                found: K::count(*found),
            });
        }
    }
    Ok(())
}

/// Whether `site` is an audio wire of the `Graph`, or an audio input port of one of its outputs.
fn audio_site_exists(graph: &Graph, site: DelaySite) -> bool {
    match site {
        DelaySite::Wire(wire) => matches!(wire, Wire::Audio { .. }) && graph.contains(wire),
        DelaySite::Output(port) => graph
            .declaration(port.key)
            .filter(|_| graph.is_output(port.key))
            .is_some_and(|d| d.audio_inputs().get(port.index).is_some()),
    }
}

/// Whether `site` is an event wire of the `Graph`. An output has no event port.
fn event_site_exists(graph: &Graph, site: DelaySite) -> bool {
    match site {
        DelaySite::Wire(wire) => matches!(wire, Wire::Event { .. }) && graph.contains(wire),
        DelaySite::Output(_) => false,
    }
}

/// Checks a `Process` against its node's declaration.
fn check_process(
    program: &crate::program::Program,
    declaration: &Declaration,
    p: &crate::program::Process,
    node: NodeKey,
    at: OpId,
    idle_audio: usize,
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
            return Err(VerifyError::PortCount {
                at,
                node,
                kind,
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
            None if idle_audio < expected => {
                return Err(VerifyError::IdleWidth {
                    at,
                    node,
                    position,
                    expected,
                    idle: idle_audio,
                });
            }
            Some(v) => {
                let found = count_of::<Audio>(&program.audio, *v);
                if found != expected {
                    return Err(VerifyError::PortSize {
                        at,
                        node,
                        kind: PortKind::AudioInput,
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
        let found = count_of::<Audio>(&program.audio, *value);
        if found != expected {
            return Err(VerifyError::PortSize {
                at,
                node,
                kind: PortKind::AudioOutput,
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
        let found = count_of::<Event>(&program.events, *value);
        if found != expected {
            return Err(VerifyError::PortSize {
                at,
                node,
                kind: PortKind::EventOutput,
                position,
                expected,
                found,
            });
        }
    }
    Ok(())
}

/// Checks that an audio sum's inputs and result have one width.
fn check_sum(sizes: &[ChannelCount], sum: &Sum<Audio>, at: OpId) -> Result<(), VerifyError> {
    let expected = count_of::<Audio>(sizes, sum.output);
    for input in &sum.inputs {
        let found = count_of::<Audio>(sizes, *input);
        if found != expected {
            return Err(VerifyError::OpSize {
                at,
                kind: ValueKind::Audio,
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
    sum: &Sum<Event>,
    at: OpId,
) -> Result<(), VerifyError> {
    let total = sum.inputs.iter().try_fold(0usize, |total, input| {
        total.checked_add(count_of::<Event>(sizes, *input))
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
    let found = count_of::<Event>(sizes, sum.output);
    if found == expected {
        Ok(())
    } else {
        Err(VerifyError::OpSize {
            at,
            kind: ValueKind::Event,
            expected,
            found,
        })
    }
}

/// Checks that a delay op is at a site of the `Graph` that no other delay op names, is no longer
/// than the bound, and moves a value into one of its own size. `known` says whether the site is a
/// site of the op's kind in the `Graph`.
fn check_delay<K: Kind>(
    sizes: &[K::Size],
    delay: &Delay<K>,
    at: OpId,
    known: bool,
    sites: &mut BTreeMap<DelaySite, OpId>,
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
    if delay.length > MAX_LATENCY.samples() {
        return Err(VerifyError::DelayLength {
            at,
            expected: MAX_LATENCY.samples().get(),
            found: delay.length.get(),
        });
    }
    let expected = count_of(sizes, delay.input);
    let found = count_of(sizes, delay.output);
    if found == expected {
        Ok(())
    } else {
        Err(VerifyError::OpSize {
            at,
            kind: K::KIND,
            expected,
            found,
        })
    }
}
