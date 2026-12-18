//! Check 1: ids, writers, the node and output tables, sizes and the schedule's task count.

use super::{Facts, VerifyError};
use crate::graph::{Graph, MAX_LATENCY};
use crate::kind::{Audio, Event, Kind, ValueKind};
use crate::plan::{Buffers, Draft};
use crate::program::{Align, Delay, Input, Join, Op, OpId, ValueId, Values};
use crate::wire::{NodeKey, Wire};
use tutti_graph_node::{EventCapacity, PortKind};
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
            reads.extend(p.audio.inputs.iter().filter_map(|i| match i {
                Input::Value(v) => Some(access(*v)),
                Input::Idle => None,
            }));
            reads.extend(p.events.inputs.iter().filter_map(|i| match i {
                Input::Value(v) => Some(access(*v)),
                Input::Idle => None,
            }));
            writes.extend(p.audio.outputs.iter().map(|v| access(*v)));
            writes.extend(p.events.outputs.iter().map(|v| access(*v)));
        }
        Op::JoinAudio(j) => {
            reads.extend(j.sources.iter().map(|v| access(*v)));
            writes.push(access(j.out));
        }
        Op::JoinEvents(j) => {
            reads.extend(j.sources.iter().map(|v| access(*v)));
            writes.push(access(j.out));
        }
        Op::AlignAudio(a) => {
            reads.push(access(a.source));
            writes.push(access(a.out));
        }
        Op::AlignEvents(a) => {
            reads.push(access(a.source));
            writes.push(access(a.out));
        }
    }
}

/// Check 1: ids, writers, the node and output tables, sizes and the schedule's task count.
pub(super) fn well_formed(graph: &Graph, draft: &Draft) -> Result<Facts, VerifyError> {
    let program = &draft.program;
    let stage_of = stage_of_tasks(draft)?;

    if !program
        .nodes
        .iter()
        .copied()
        .eq(graph.nodes().map(|(key, _)| key))
    {
        return Err(VerifyError::NodeTable);
    }
    if !program
        .outputs
        .iter()
        .map(|o| o.0)
        .eq(graph.outputs().map(|(key, _)| key))
    {
        return Err(VerifyError::OutputKeys);
    }

    let idle_audio = draft.idle.count();
    check_buffers(&program.audio.values, &draft.audio)?;
    check_buffers(&program.events.values, &draft.events)?;
    check_delays(&program.audio.delays, |key| match key {
        crate::program::AudioDelayKey::Wire(w) => {
            matches!(w, Wire::Audio { .. }) && graph.contains(*w)
        }
        crate::program::AudioDelayKey::Output(port) => graph
            .declaration(port.key)
            .filter(|_| graph.is_output(port.key))
            .is_some_and(|d| d.audio_inputs().get(port.index).is_some()),
    })?;
    check_delays(&program.events.delays, |wire| {
        matches!(wire, Wire::Event { .. }) && graph.contains(*wire)
    })?;

    let audio_values = program.audio.values.len();
    let total = audio_values + program.events.values.len();
    let mut facts = Facts {
        stage_of,
        stages: draft.stages.num_stages(),
        audio_values,
        writer: Vec::new(),
        reads: Vec::new(),
        output_values: Vec::new(),
    };
    let mut writer: Vec<Option<OpId>> = vec![None; total];
    let mut processed: Vec<Option<OpId>> = vec![None; program.nodes.len()];
    let mut audio_users: Vec<Option<OpId>> = vec![None; program.audio.delays.len()];
    let mut event_users: Vec<Option<OpId>> = vec![None; program.events.delays.len()];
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
                    ValueKind::Audio => program.audio.values.len(),
                    ValueKind::Event => program.events.values.len(),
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
                    let node = *program
                        .nodes
                        .get(p.node.get() as usize)
                        .ok_or(VerifyError::UnknownNode { at, node: p.node })?;
                    if let Some(first) = processed[p.node.get() as usize].replace(at) {
                        return Err(VerifyError::DuplicateProcess {
                            node,
                            first,
                            second: at,
                        });
                    }
                    if let Some(declaration) = graph.declaration(node) {
                        check_process(program, declaration, p, node, at, idle_audio)?;
                    }
                }
                Op::JoinAudio(j) => check_join(&program.audio.values, j, at)?,
                Op::JoinEvents(j) => check_join_events(&program.events.values, j, at)?,
                Op::AlignAudio(a) => {
                    check_align(
                        &program.audio.values,
                        &program.audio.delays,
                        a,
                        at,
                        &mut audio_users,
                    )?;
                }
                Op::AlignEvents(a) => {
                    check_align(
                        &program.events.values,
                        &program.events.delays,
                        a,
                        at,
                        &mut event_users,
                    )?;
                }
            }
        }
    }

    for (index, node) in program.nodes.iter().enumerate() {
        if processed[index].is_none() {
            return Err(VerifyError::MissingProcess { node: *node });
        }
    }

    for ((key, input), (_, declaration)) in program.outputs.iter().zip(graph.outputs()) {
        let expected = declaration
            .audio_inputs()
            .iter()
            .next()
            .map_or(0, |(_, map)| map.channels().count());
        match input {
            Input::Idle => {
                if idle_audio < expected {
                    return Err(VerifyError::OutputSize {
                        output: *key,
                        expected,
                        found: idle_audio,
                    });
                }
            }
            Input::Value(v) => {
                let Some(found) = program.audio.values.size(*v) else {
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

/// Checks that the buffers map each value to a buffer of the value's size.
fn check_buffers<K: Kind>(values: &Values<K>, buffers: &Buffers<K>) -> Result<(), VerifyError> {
    let kind = K::KIND;
    if buffers.of_value.len() != values.len() {
        return Err(VerifyError::ValueCount {
            kind,
            values: values.len(),
            mapped: buffers.of_value.len(),
        });
    }
    for (id, (buffer, size)) in buffers.of_value.iter().zip(&values.sizes).enumerate() {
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

/// Checks that delays are sorted by key without repeat and that `known` accepts each key.
fn check_delays<K: Kind>(
    delays: &[Delay<K>],
    known: impl Fn(&K::DelayKey) -> bool,
) -> Result<(), VerifyError> {
    let kind = K::KIND;
    if !delays.windows(2).all(|pair| pair[0].key < pair[1].key) {
        return Err(VerifyError::DelayTable { kind });
    }
    if let Some(delay) = delays.iter().position(|d| !known(&d.key)) {
        return Err(VerifyError::UnknownDelayKey {
            kind,
            delay: u32::try_from(delay).unwrap_or(u32::MAX),
        });
    }
    match delays.iter().position(|d| d.len > MAX_LATENCY.samples()) {
        Some(delay) => Err(VerifyError::DelayTooLong {
            kind,
            delay: u32::try_from(delay).unwrap_or(u32::MAX),
            len: delays[delay].len.get(),
        }),
        None => Ok(()),
    }
}

/// Checks a `Process` against its node's declaration.
fn check_process(
    program: &crate::program::Program,
    declaration: &tutti_graph_node::Declaration,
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
            Input::Idle if idle_audio < expected => {
                return Err(VerifyError::IdleWidth {
                    at,
                    node,
                    position,
                    expected,
                    idle: idle_audio,
                });
            }
            Input::Value(v) => {
                let found = program.audio.values.size(*v).map_or(0, |s| s.count());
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
            Input::Idle => {}
        }
    }
    for (position, ((_, map), value)) in declaration
        .audio_outputs()
        .iter()
        .zip(&p.audio.outputs)
        .enumerate()
    {
        let expected = map.channels().count();
        let found = program.audio.values.size(*value).map_or(0, |s| s.count());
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
        let found = program.events.values.size(*value).map_or(0, Event::count);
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

/// Checks that an audio join's sources and result have one width.
fn check_join(values: &Values<Audio>, join: &Join<Audio>, at: OpId) -> Result<(), VerifyError> {
    let expected = values.size(join.out).map_or(0, Audio::count);
    for source in &join.sources {
        let found = values.size(*source).map_or(0, Audio::count);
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

/// Checks that an event join holds the sum of its sources' capacities, and that the sum is a
/// capacity.
fn check_join_events(
    values: &Values<Event>,
    join: &Join<Event>,
    at: OpId,
) -> Result<(), VerifyError> {
    let sum = join.sources.iter().try_fold(0usize, |sum, source| {
        sum.checked_add(values.size(*source).map_or(0, Event::count))
    });
    let expected = match sum {
        Some(sum) if sum <= EventCapacity::MAX.get() => sum,
        Some(sum) => return Err(VerifyError::JoinCapacity { at, sum }),
        None => {
            return Err(VerifyError::JoinCapacity {
                at,
                sum: usize::MAX,
            });
        }
    };
    let found = values.size(join.out).map_or(0, Event::count);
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

/// Checks that an align names a delay and moves a value into one of its own size.
fn check_align<K: Kind>(
    values: &Values<K>,
    delays: &[Delay<K>],
    align: &Align<K>,
    at: OpId,
    users: &mut [Option<OpId>],
) -> Result<(), VerifyError> {
    let kind = K::KIND;
    if align.delay.get() as usize >= delays.len() {
        return Err(VerifyError::UnknownDelay {
            at,
            kind,
            delay: align.delay.get(),
        });
    }
    if let Some(first) = users[align.delay.get() as usize].replace(at) {
        return Err(VerifyError::DelayShared {
            kind,
            delay: align.delay.get(),
            first,
            second: at,
        });
    }
    let expected = values.size(align.source).map_or(0, K::count);
    let found = values.size(align.out).map_or(0, K::count);
    if found == expected {
        Ok(())
    } else {
        Err(VerifyError::OpSize {
            at,
            kind,
            expected,
            found,
        })
    }
}
