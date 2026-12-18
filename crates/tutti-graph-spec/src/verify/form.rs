//! Check 1: ids, writers, the node and output tables, sizes and the schedule's task count.

use super::{Facts, OpAt, ValueRef, VerifyError};
use crate::graph::{MAX_LATENCY, PortRef, Spec};
use crate::key::NodeKey;
use crate::plan::Plan;
use crate::program::{
    Align, Audio, Delay, Event, Input, Join, Kind, Op, ValueId, ValueKind, Values,
};
use crate::slots::Arena;
use tutti_buffers::ChannelCount;
use tutti_graph_node::{EventCapacity, PortKind};
use tutti_graph_pool::TaskId;

fn value_ref<K: Kind>(id: ValueId<K>) -> ValueRef {
    ValueRef {
        kind: K::KIND,
        id: id.get(),
    }
}

/// How a size of a kind counts: channels for audio, events for events (none for the idle buffer).
trait Count: Kind {
    fn count(size: Self::Size) -> usize;
}

impl Count for Audio {
    fn count(size: ChannelCount) -> usize {
        size.count()
    }
}

impl Count for Event {
    fn count(size: Option<EventCapacity>) -> usize {
        size.map_or(0, EventCapacity::get)
    }
}

fn task_id(index: usize) -> TaskId {
    TaskId::new(u32::try_from(index).unwrap_or(u32::MAX))
}

/// Pushes the values `op` reads and writes.
fn accesses(op: &Op, reads: &mut Vec<ValueRef>, writes: &mut Vec<ValueRef>) {
    match op {
        Op::Process(p) => {
            reads.extend(p.audio.inputs.iter().filter_map(|i| match i {
                Input::Value(v) => Some(value_ref(*v)),
                Input::Idle => None,
            }));
            reads.extend(p.events.inputs.iter().filter_map(|i| match i {
                Input::Value(v) => Some(value_ref(*v)),
                Input::Idle => None,
            }));
            writes.extend(p.audio.outputs.iter().map(|v| value_ref(*v)));
            writes.extend(p.events.outputs.iter().map(|v| value_ref(*v)));
        }
        Op::JoinAudio(j) => {
            reads.extend(j.sources.iter().map(|v| value_ref(*v)));
            writes.push(value_ref(j.out));
        }
        Op::JoinEvents(j) => {
            reads.extend(j.sources.iter().map(|v| value_ref(*v)));
            writes.push(value_ref(j.out));
        }
        Op::AlignAudio(a) => {
            reads.push(value_ref(a.source));
            writes.push(value_ref(a.out));
        }
        Op::AlignEvents(a) => {
            reads.push(value_ref(a.source));
            writes.push(value_ref(a.out));
        }
    }
}

/// Check 1: ids, writers, the node and output tables, sizes and the schedule's task count.
pub(super) fn well_formed(spec: &Spec, plan: &Plan) -> Result<Facts, VerifyError> {
    let program = &plan.program;
    let stage_of = schedule_stages(plan)?;

    if !program
        .nodes
        .iter()
        .copied()
        .eq(spec.nodes().map(|(key, _)| key))
    {
        return Err(VerifyError::NodeTable);
    }
    if !program
        .outputs
        .iter()
        .map(|o| o.0)
        .eq(spec.outputs().map(|(key, _)| key))
    {
        return Err(VerifyError::OutputTable);
    }

    let idle_audio = check_arena(&program.audio.values, &plan.slots.audio)?;
    check_arena(&program.events.values, &plan.slots.events)?;
    check_delays(&program.audio.delays, |key| match key {
        crate::program::AudioDelayKey::Wire(w) => spec.contains_wire(*w),
        crate::program::AudioDelayKey::Output(port) => spec
            .declaration(port.key)
            .filter(|_| spec.is_output(port.key))
            .is_some_and(|d| d.audio_inputs().get(port.index).is_some()),
    })?;
    check_delays(&program.events.delays, |wire| spec.contains_wire(*wire))?;

    let audio_values = program.audio.values.len();
    let total = audio_values + program.events.values.len();
    let mut facts = Facts {
        stage_of,
        stages: plan.schedule.num_stages(),
        audio_values,
        writer: Vec::new(),
        reads: Vec::new(),
        output_values: Vec::new(),
    };
    let mut writer: Vec<Option<OpAt>> = vec![None; total];
    let mut processed: Vec<Option<OpAt>> = vec![None; program.nodes.len()];
    let mut audio_users: Vec<Option<OpAt>> = vec![None; program.audio.delays.len()];
    let mut event_users: Vec<Option<OpAt>> = vec![None; program.events.delays.len()];
    let (mut reads, mut writes) = (Vec::new(), Vec::new());

    for (t, task) in program.tasks.iter().enumerate() {
        for (i, op) in task.ops.iter().enumerate() {
            let at = OpAt {
                task: task_id(t),
                op: i,
            };
            reads.clear();
            writes.clear();
            accesses(op, &mut reads, &mut writes);
            for &value in reads.iter().chain(&writes) {
                let len = match value.kind {
                    ValueKind::Audio => program.audio.values.len(),
                    ValueKind::Event => program.events.values.len(),
                };
                if value.id as usize >= len {
                    return Err(VerifyError::UnknownValue { at, value });
                }
            }
            for &value in &reads {
                facts.reads.push((facts.index(value), at));
            }
            for &value in &writes {
                let slot = &mut writer[facts.index(value)];
                if let Some(first) = *slot {
                    return Err(VerifyError::TwoWriters {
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
                    if let Some(declaration) = spec.declaration(node) {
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

    for ((key, input), (_, declaration)) in program.outputs.iter().zip(spec.outputs()) {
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
                    return Err(VerifyError::UnknownOutputValue {
                        output: *key,
                        value: value_ref(*v),
                    });
                };
                if found.count() != expected {
                    return Err(VerifyError::OutputSize {
                        output: *key,
                        expected,
                        found: found.count(),
                    });
                }
                facts.output_values.push(facts.index(value_ref(*v)));
            }
        }
    }

    let mut resolved = Vec::with_capacity(total);
    for (index, slot) in writer.iter().enumerate() {
        match slot {
            Some(at) => resolved.push(*at),
            None => {
                return Err(VerifyError::NoWriter {
                    value: facts.value(index),
                });
            }
        }
    }
    facts.writer = resolved;
    Ok(facts)
}

/// The stage of each task, or the error if the schedule counts a different number of tasks than the
/// program holds. The tasks are listed in the order they run, so the stage ends say which stage
/// each belongs to.
fn schedule_stages(plan: &Plan) -> Result<Vec<usize>, VerifyError> {
    let (program, schedule) = (plan.program.tasks.len(), plan.schedule.len());
    if program != schedule {
        return Err(VerifyError::TaskCount { program, schedule });
    }
    let mut stage_of = vec![0; program];
    for stage in 0..plan.schedule.num_stages() {
        if let Some(tasks) = plan.schedule.stage(stage) {
            stage_of[tasks].fill(stage);
        }
    }
    Ok(stage_of)
}

/// Checks that an arena maps each value to a buffer of the value's size, and returns the idle buffer's
/// size as a number.
fn check_arena<K: Count>(values: &Values<K>, arena: &Arena<K>) -> Result<usize, VerifyError> {
    let kind = K::KIND;
    let Some(idle) = arena.sizes.first() else {
        return Err(VerifyError::NoIdleBuffer { kind });
    };
    if arena.of_value.len() != values.len() {
        return Err(VerifyError::ArenaLength {
            kind,
            values: values.len(),
            mapped: arena.of_value.len(),
        });
    }
    for (id, (buffer, size)) in arena.of_value.iter().zip(&values.sizes).enumerate() {
        let value = ValueRef {
            kind,
            id: u32::try_from(id).unwrap_or(u32::MAX),
        };
        let Some(found) = arena.size_of(*buffer) else {
            return Err(VerifyError::UnknownBuffer {
                value,
                buffer: buffer.get(),
            });
        };
        if found != *size {
            return Err(VerifyError::BufferSize {
                value,
                buffer: buffer.get(),
                expected: K::count(*size),
                found: K::count(found),
            });
        }
    }
    Ok(K::count(*idle))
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
    at: OpAt,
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
    let port = |kind, position| PortRef {
        key: node,
        kind,
        position,
    };
    for (position, ((_, map), input)) in declaration
        .audio_inputs()
        .iter()
        .zip(&p.audio.inputs)
        .enumerate()
    {
        let expected = map.channels().count();
        let port = port(PortKind::AudioInput, position);
        match input {
            Input::Idle if idle_audio < expected => {
                return Err(VerifyError::IdleBufferTooNarrow {
                    at,
                    port,
                    expected,
                    idle: idle_audio,
                });
            }
            Input::Value(v) => {
                let found = program.audio.values.size(*v).map_or(0, |s| s.count());
                if found != expected {
                    return Err(VerifyError::PortSize {
                        at,
                        port,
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
                port: port(PortKind::AudioOutput, position),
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
                port: port(PortKind::EventOutput, position),
                expected,
                found,
            });
        }
    }
    Ok(())
}

/// Checks that an audio join's sources and result have one width.
fn check_join(values: &Values<Audio>, join: &Join<Audio>, at: OpAt) -> Result<(), VerifyError> {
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
    at: OpAt,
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
fn check_align<K: Count>(
    values: &Values<K>,
    delays: &[Delay<K>],
    align: &Align<K>,
    at: OpAt,
    users: &mut [Option<OpAt>],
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
