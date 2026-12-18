//! The verifier: the checks that alone make a [`VerifiedPlan`].
//!
//! It derives every access from the program and the schedule inside the plan and reads the `Spec`
//! only for the declarations, the keys and the wires. It shares no code with the compiler that
//! builds plans.

use crate::key::NodeKey;
use crate::plan::Plan;
use crate::program::{
    Align, Audio, Delay, Event, Input, Join, Kind, NodeIndex, Op, ValueKind, Values,
};
use crate::slots::Arena;
use crate::spec::{MAX_LATENCY, PortRef, Spec};
use core::fmt;
use tutti_graph_node::{EventCapacity, PortKind};
use tutti_graph_pool::TaskId;

/// A value of a plan, named by its kind and its id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ValueRef {
    /// The kind the value belongs to.
    pub kind: ValueKind,
    /// The value's id in that kind.
    pub id: u32,
}

impl fmt::Display for ValueRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} value {}", self.kind, self.id)
    }
}

/// An op of a plan, named by its task and its position in the task.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OpAt {
    /// The task that holds the op.
    pub task: TaskId,
    /// The op's position in the task.
    pub op: usize,
}

impl fmt::Display for OpAt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "op {} of task {}", self.op, self.task)
    }
}

/// The three checks of the verifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Check {
    /// Every id is in range, every value has one writer, every node has one `Process`, and sizes
    /// agree with the declarations.
    WellFormed,
    /// Every read follows its write: in an earlier stage, or earlier in the same task.
    Ordered,
    /// Values that share a run have disjoint stage intervals, and none is in the idle run.
    Stored,
}

/// Why a plan was refused. Each variant belongs to one [`Check`], which
/// [`check`](VerifyError::check) names. A refusal from a compiler is a bug in the compiler.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum VerifyError {
    /// The schedule lists a task the program does not have.
    #[error("the schedule lists task {task}, which the program does not have")]
    UnknownTask {
        /// The task listed.
        task: TaskId,
    },
    /// The schedule lists a task twice.
    #[error("the schedule lists task {task} more than once")]
    TaskRepeated {
        /// The task listed twice.
        task: TaskId,
    },
    /// The schedule does not list a task.
    #[error("the schedule does not list task {task}")]
    TaskUnscheduled {
        /// The task left out.
        task: TaskId,
    },
    /// The program's node table is not the keys of the `Spec`'s nodes in order.
    #[error("the program's node table is not the Spec's nodes in key order")]
    NodeTable,
    /// The program's outputs are not the `Spec`'s outputs in key order.
    #[error("the program's outputs are not the Spec's outputs in key order")]
    OutputTable,
    /// An arena has no run, so no idle run.
    #[error("the {kind} arena has no idle run")]
    NoIdleRun {
        /// The kind of the arena.
        kind: ValueKind,
    },
    /// An arena does not map every value to a run.
    #[error("the {kind} arena maps {mapped} values, and the program has {values}")]
    ArenaLength {
        /// The kind of the arena.
        kind: ValueKind,
        /// How many values the program has.
        values: usize,
        /// How many values the arena maps.
        mapped: usize,
    },
    /// A value is assigned a run that does not exist.
    #[error("{value} is in run {run}, which does not exist")]
    UnknownRun {
        /// The value.
        value: ValueRef,
        /// The run.
        run: u32,
    },
    /// A value's run is not of the value's size.
    #[error("{value} has size {expected} and its run {run} has size {found}")]
    RunSize {
        /// The value.
        value: ValueRef,
        /// The run.
        run: u32,
        /// The size of the value.
        expected: usize,
        /// The size of the run.
        found: usize,
    },
    /// A delay table is not sorted by key with no repeat.
    #[error("the {kind} delays are not sorted by key without repeats")]
    DelayTable {
        /// The kind of the delays.
        kind: ValueKind,
    },
    /// A delay is keyed by a wire or an output port the `Spec` does not have.
    #[error("{kind} delay {delay} is keyed by a wire or port the Spec does not have")]
    UnknownDelayKey {
        /// The kind of the delay.
        kind: ValueKind,
        /// The delay.
        delay: u32,
    },
    /// A delay is longer than [`MAX_LATENCY`]: a backstop, since no edit of a `Spec` can lead to one.
    #[error("{kind} delay {delay} is {len} frames long, past the bound of {} frames", MAX_LATENCY.samples().get())]
    DelayTooLong {
        /// The kind of the delay.
        kind: ValueKind,
        /// The delay.
        delay: u32,
        /// Its length in frames.
        len: usize,
    },
    /// An op names a value the program does not have.
    #[error("{at} names {value}, which does not exist")]
    UnknownValue {
        /// The op.
        at: OpAt,
        /// The value.
        value: ValueRef,
    },
    /// An output reads a value the program does not have.
    #[error("the output {output} reads {value}, which does not exist")]
    UnknownOutputValue {
        /// The output.
        output: NodeKey,
        /// The value.
        value: ValueRef,
    },
    /// An align names a delay the program does not have.
    #[error("{at} names {kind} delay {delay}, which does not exist")]
    UnknownDelay {
        /// The op.
        at: OpAt,
        /// The kind of the delay.
        kind: ValueKind,
        /// The delay.
        delay: u32,
    },
    /// Two aligns name one delay.
    #[error("{first} and {second} both name {kind} delay {delay}: a delay line has one align")]
    DelayShared {
        /// The kind of the delay.
        kind: ValueKind,
        /// The delay.
        delay: u32,
        /// The first align.
        first: OpAt,
        /// The second align.
        second: OpAt,
    },
    /// A `Process` names a node the program's table does not have.
    #[error("{at} processes {node:?}, which is not in the node table")]
    UnknownNode {
        /// The op.
        at: OpAt,
        /// The node index.
        node: NodeIndex,
    },
    /// A node has two `Process` ops.
    #[error("the node {node} is processed by {first} and by {second}")]
    DuplicateProcess {
        /// The node.
        node: NodeKey,
        /// The first op.
        first: OpAt,
        /// The second op.
        second: OpAt,
    },
    /// A node has no `Process` op.
    #[error("the node {node} has no Process op")]
    MissingProcess {
        /// The node.
        node: NodeKey,
    },
    /// A `Process` has a different number of ports of a kind than the declaration.
    #[error("{at} has {found} {kind} ports for {node}, whose declaration has {expected}")]
    PortCount {
        /// The op.
        at: OpAt,
        /// The node.
        node: NodeKey,
        /// The kind of port.
        kind: PortKind,
        /// The count in the declaration.
        expected: usize,
        /// The count in the op.
        found: usize,
    },
    /// A port's value is not of the size the declaration states.
    #[error("{at}: the {} port {} of node {} has size {found}, the declaration states {expected}", .port.kind, .port.position, .port.key)]
    PortSize {
        /// The op.
        at: OpAt,
        /// The port.
        port: PortRef,
        /// The size in the declaration: a width or a capacity.
        expected: usize,
        /// The size of the value.
        found: usize,
    },
    /// An input port with no wire reads an idle run narrower than the port.
    #[error("{at}: the idle audio run has width {idle} and the input port {} of node {} needs {expected}", .port.position, .port.key)]
    IdleRunTooNarrow {
        /// The op.
        at: OpAt,
        /// The port.
        port: PortRef,
        /// The width of the port.
        expected: usize,
        /// The width of the idle run.
        idle: usize,
    },
    /// An output reads a value or the idle run of the wrong width.
    #[error(
        "the output {output} has width {expected} and reads a value or the idle run of width {found}"
    )]
    OutputSize {
        /// The output.
        output: NodeKey,
        /// The width of the output.
        expected: usize,
        /// The width it reads.
        found: usize,
    },
    /// An event join's sources hold more events together than an [`EventCapacity`] can.
    #[error("{at}: the sources of an event join hold {sum} events, at most {} fit", EventCapacity::MAX.get())]
    JoinCapacity {
        /// The op.
        at: OpAt,
        /// The sum of the sources' capacities, `usize::MAX` if it overflows.
        sum: usize,
    },
    /// A join or an align has values of sizes that do not fit.
    #[error("{at}: a {kind} op needs size {expected} and finds {found}")]
    OpSize {
        /// The op.
        at: OpAt,
        /// The kind of the op.
        kind: ValueKind,
        /// The size the op needs.
        expected: usize,
        /// The size it finds.
        found: usize,
    },
    /// A value that some op or output reads has no writer.
    #[error("{value} has no writer")]
    NoWriter {
        /// The value.
        value: ValueRef,
    },
    /// A value has two writers.
    #[error("{value} is written by {first} and by {second}")]
    TwoWriters {
        /// The value.
        value: ValueRef,
        /// The first writer.
        first: OpAt,
        /// The second writer.
        second: OpAt,
    },
    /// A read is not after its write.
    #[error("{reader} reads {value} written by {writer}, which does not run before it")]
    ReadBeforeWrite {
        /// The value.
        value: ValueRef,
        /// The op that writes it.
        writer: OpAt,
        /// The op that reads it.
        reader: OpAt,
    },
    /// A value is assigned the idle run.
    #[error("{value} is assigned the idle run")]
    IdleRunAssigned {
        /// The value.
        value: ValueRef,
    },
    /// Two values live in one stage share a run.
    #[error("{first} and {second} are live in one stage and share run {run}")]
    SharedRun {
        /// The kind of the run.
        kind: ValueKind,
        /// The run.
        run: u32,
        /// The value that starts first.
        first: ValueRef,
        /// The value whose interval overlaps it.
        second: ValueRef,
    },
}

impl VerifyError {
    /// The check the error comes from.
    #[must_use]
    pub const fn check(&self) -> Check {
        match self {
            Self::ReadBeforeWrite { .. } => Check::Ordered,
            Self::IdleRunAssigned { .. } | Self::SharedRun { .. } => Check::Stored,
            _ => Check::WellFormed,
        }
    }
}

/// A plan the verifier accepted.
///
/// Its only constructor is [`verify`](Self::verify): there is no `From`, `Default` or `Deserialize`,
/// and the plan inside is offered only by reference. Any `VerifiedPlan` that exists has passed the
/// three checks, whichever code built the plan.
///
/// When it is accepted, every id is in range; every value has one writer; the program has one
/// `Process` for each node of the `Spec`; every port's size, and every run's, agrees with the
/// declarations; every read follows its write by the schedule's own order; and values that share a
/// run have disjoint stage intervals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedPlan(Plan);

impl VerifiedPlan {
    /// Checks `plan` against `spec` and wraps it if every check holds.
    ///
    /// The checks run in order and the first to fail is the error: well-formed, then ordered, then
    /// stored. Ordering and storage are decided from the schedule's stages alone: a task's stage is
    /// the position of its group in the schedule, and a value is live from the stage of its writer
    /// to the last stage of a reader, or to one past the last stage if it is an output's value.
    /// Time is linear in the size of the plan.
    ///
    /// # Errors
    ///
    /// [`VerifyError`], naming the check that failed and the ops or values involved.
    pub fn verify(spec: &Spec, plan: Plan) -> Result<Self, VerifyError> {
        let facts = well_formed(spec, &plan)?;
        ordered(&facts)?;
        stored(&plan, &facts)?;
        Ok(Self(plan))
    }

    /// The plan.
    #[must_use]
    pub const fn plan(&self) -> &Plan {
        &self.0
    }
}

/// What the first check learns and the other two use.
struct Facts {
    /// The stage of each task.
    stage_of: Vec<usize>,
    /// How many stages the schedule has.
    stages: usize,
    /// How many audio values there are: events are numbered after them in one list.
    audio_values: usize,
    /// The writer of each value, audio first.
    writer: Vec<OpAt>,
    /// Every read of a value by an op, with the reader.
    reads: Vec<(usize, OpAt)>,
    /// The values the outputs read.
    output_values: Vec<usize>,
}

impl Facts {
    fn index(&self, value: ValueRef) -> usize {
        match value.kind {
            ValueKind::Audio => value.id as usize,
            ValueKind::Event => self.audio_values + value.id as usize,
        }
    }

    fn value(&self, index: usize) -> ValueRef {
        let (kind, base) = if index < self.audio_values {
            (ValueKind::Audio, 0)
        } else {
            (ValueKind::Event, self.audio_values)
        };
        ValueRef {
            kind,
            id: u32::try_from(index - base).unwrap_or(u32::MAX),
        }
    }
}

fn audio(id: crate::program::ValueId<Audio>) -> ValueRef {
    ValueRef {
        kind: ValueKind::Audio,
        id: id.get(),
    }
}

fn events(id: crate::program::ValueId<Event>) -> ValueRef {
    ValueRef {
        kind: ValueKind::Event,
        id: id.get(),
    }
}

fn task_id(index: usize) -> TaskId {
    TaskId::new(u32::try_from(index).unwrap_or(u32::MAX))
}

/// Pushes the values `op` reads and writes.
fn accesses(op: &Op, reads: &mut Vec<ValueRef>, writes: &mut Vec<ValueRef>) {
    match op {
        Op::Process(p) => {
            reads.extend(p.audio_inputs.iter().filter_map(|i| match i {
                Input::Value(v) => Some(audio(*v)),
                Input::Idle => None,
            }));
            reads.extend(p.event_inputs.iter().filter_map(|i| match i {
                Input::Value(v) => Some(events(*v)),
                Input::Idle => None,
            }));
            writes.extend(p.audio_outputs.iter().map(|v| audio(*v)));
            writes.extend(p.event_outputs.iter().map(|v| events(*v)));
        }
        Op::JoinAudio(j) => {
            reads.extend(j.sources.iter().map(|v| audio(*v)));
            writes.push(audio(j.out));
        }
        Op::JoinEvents(j) => {
            reads.extend(j.sources.iter().map(|v| events(*v)));
            writes.push(events(j.out));
        }
        Op::AlignAudio(a) => {
            reads.push(audio(a.source));
            writes.push(audio(a.out));
        }
        Op::AlignEvents(a) => {
            reads.push(events(a.source));
            writes.push(events(a.out));
        }
    }
}

/// Check 1: ids, writers, the node and output tables, sizes and the schedule's coverage.
fn well_formed(spec: &Spec, plan: &Plan) -> Result<Facts, VerifyError> {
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

    let idle_audio = check_arena(&program.audio, &plan.slots.audio, |s| s.count())?;
    check_arena(&program.events, &plan.slots.events, events_in)?;
    check_delays(&program.audio_delays, |key| match key {
        crate::program::AudioDelayKey::Wire(w) => spec.contains_wire(*w),
        crate::program::AudioDelayKey::Output(port) => spec
            .declaration(port.key)
            .filter(|_| spec.is_output(port.key))
            .is_some_and(|d| d.audio_inputs().get(port.index).is_some()),
    })?;
    check_delays(&program.event_delays, |wire| spec.contains_wire(*wire))?;

    let audio_values = program.audio.len();
    let total = audio_values + program.events.len();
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
    let mut audio_users: Vec<Option<OpAt>> = vec![None; program.audio_delays.len()];
    let mut event_users: Vec<Option<OpAt>> = vec![None; program.event_delays.len()];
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
                    ValueKind::Audio => program.audio.len(),
                    ValueKind::Event => program.events.len(),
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
                Op::JoinAudio(j) => check_join(&program.audio, j, at, |s| s.count())?,
                Op::JoinEvents(j) => check_join_events(&program.events, j, at)?,
                Op::AlignAudio(a) => {
                    check_align(
                        &program.audio,
                        &program.audio_delays,
                        a,
                        at,
                        &mut audio_users,
                        |s| s.count(),
                    )?;
                }
                Op::AlignEvents(a) => {
                    check_align(
                        &program.events,
                        &program.event_delays,
                        a,
                        at,
                        &mut event_users,
                        events_in,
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
                let Some(found) = program.audio.size(*v) else {
                    return Err(VerifyError::UnknownOutputValue {
                        output: *key,
                        value: audio(*v),
                    });
                };
                if found.count() != expected {
                    return Err(VerifyError::OutputSize {
                        output: *key,
                        expected,
                        found: found.count(),
                    });
                }
                facts.output_values.push(facts.index(audio(*v)));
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

/// The stage of each task, or the error if the schedule does not list every task once.
fn schedule_stages(plan: &Plan) -> Result<Vec<usize>, VerifyError> {
    let mut stage_of = vec![usize::MAX; plan.program.tasks.len()];
    for stage in 0..plan.schedule.num_stages() {
        for &task in plan.schedule.stage(stage).unwrap_or_default() {
            let slot = stage_of
                .get_mut(task.get() as usize)
                .ok_or(VerifyError::UnknownTask { task })?;
            if *slot != usize::MAX {
                return Err(VerifyError::TaskRepeated { task });
            }
            *slot = stage;
        }
    }
    if let Some(missing) = stage_of.iter().position(|&s| s == usize::MAX) {
        return Err(VerifyError::TaskUnscheduled {
            task: task_id(missing),
        });
    }
    Ok(stage_of)
}

/// Checks that an arena maps each value to a run of the value's size, and returns the idle run's
/// size as a number.
fn check_arena<K: Kind>(
    values: &Values<K>,
    arena: &Arena<K>,
    number: impl Fn(K::Size) -> usize,
) -> Result<usize, VerifyError> {
    let kind = K::KIND;
    let Some(idle) = arena.sizes.first() else {
        return Err(VerifyError::NoIdleRun { kind });
    };
    if arena.of_value.len() != values.len() {
        return Err(VerifyError::ArenaLength {
            kind,
            values: values.len(),
            mapped: arena.of_value.len(),
        });
    }
    for (id, (run, size)) in arena.of_value.iter().zip(&values.sizes).enumerate() {
        let value = ValueRef {
            kind,
            id: u32::try_from(id).unwrap_or(u32::MAX),
        };
        let Some(found) = arena.size_of(*run) else {
            return Err(VerifyError::UnknownRun {
                value,
                run: run.get(),
            });
        };
        if found != *size {
            return Err(VerifyError::RunSize {
                value,
                run: run.get(),
                expected: number(*size),
                found: number(found),
            });
        }
    }
    Ok(number(*idle))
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
            p.audio_inputs.len(),
        ),
        (
            PortKind::AudioOutput,
            declaration.audio_outputs().len(),
            p.audio_outputs.len(),
        ),
        (
            PortKind::EventInput,
            declaration.event_inputs().len(),
            p.event_inputs.len(),
        ),
        (
            PortKind::EventOutput,
            declaration.event_outputs().len(),
            p.event_outputs.len(),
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
        .zip(&p.audio_inputs)
        .enumerate()
    {
        let expected = map.channels().count();
        let port = port(PortKind::AudioInput, position);
        match input {
            Input::Idle if idle_audio < expected => {
                return Err(VerifyError::IdleRunTooNarrow {
                    at,
                    port,
                    expected,
                    idle: idle_audio,
                });
            }
            Input::Value(v) => {
                let found = program.audio.size(*v).map_or(0, |s| s.count());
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
        .zip(&p.audio_outputs)
        .enumerate()
    {
        let expected = map.channels().count();
        let found = program.audio.size(*value).map_or(0, |s| s.count());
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
        .zip(&p.event_outputs)
        .enumerate()
    {
        let expected = capacity.get();
        let found = program.events.size(*value).map_or(0, events_in);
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
fn check_join<K: Kind>(
    values: &Values<K>,
    join: &Join<K>,
    at: OpAt,
    number: impl Fn(K::Size) -> usize,
) -> Result<(), VerifyError> {
    let kind = K::KIND;
    let expected = values.size(join.out).map_or(0, &number);
    for source in &join.sources {
        let found = values.size(*source).map_or(0, &number);
        if found != expected {
            return Err(VerifyError::OpSize {
                at,
                kind,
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
        sum.checked_add(values.size(*source).map_or(0, events_in))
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
    let found = values.size(join.out).map_or(0, events_in);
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
    at: OpAt,
    users: &mut [Option<OpAt>],
    number: impl Fn(K::Size) -> usize,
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
    let expected = values.size(align.source).map_or(0, &number);
    let found = values.size(align.out).map_or(0, &number);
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

/// Check 2: every read comes after its write, in an earlier stage or earlier in the same task.
fn ordered(facts: &Facts) -> Result<(), VerifyError> {
    for &(value, reader) in &facts.reads {
        let writer = facts.writer[value];
        let before = facts.stage_of[writer.task.get() as usize]
            < facts.stage_of[reader.task.get() as usize]
            || (writer.task == reader.task && writer.op < reader.op);
        if !before {
            return Err(VerifyError::ReadBeforeWrite {
                value: facts.value(value),
                writer,
                reader,
            });
        }
    }
    Ok(())
}

/// Check 3: values in one run have disjoint stage intervals, and none is in the idle run.
fn stored(plan: &Plan, facts: &Facts) -> Result<(), VerifyError> {
    // The stage interval of each value: from its writer's stage to its last reader's, or to one
    // past the last stage for the value of an output.
    let mut end: Vec<usize> = facts
        .writer
        .iter()
        .map(|w| facts.stage_of[w.task.get() as usize])
        .collect();
    let start = end.clone();
    for &(value, reader) in &facts.reads {
        end[value] = end[value].max(facts.stage_of[reader.task.get() as usize]);
    }
    for &value in &facts.output_values {
        end[value] = facts.stages;
    }

    let runs: Vec<(ValueKind, u32, usize)> = plan
        .slots
        .audio
        .of_value
        .iter()
        .enumerate()
        .map(|(id, run)| (ValueKind::Audio, run.get(), id))
        .chain(
            plan.slots
                .events
                .of_value
                .iter()
                .enumerate()
                .map(|(id, run)| (ValueKind::Event, run.get(), facts.audio_values + id)),
        )
        .collect();

    if let Some(&(_, _, value)) = runs.iter().find(|&&(_, run, _)| run == 0) {
        return Err(VerifyError::IdleRunAssigned {
            value: facts.value(value),
        });
    }

    let mut order: Vec<(ValueKind, u32, usize, usize)> = runs
        .into_iter()
        .map(|(kind, run, value)| (kind, run, start[value], value))
        .collect();
    order.sort_unstable();
    let mut live: Option<(ValueKind, u32, usize)> = None;
    for &(kind, run, s, value) in &order {
        if let Some((live_kind, live_run, holder)) = live
            && (live_kind, live_run) == (kind, run)
            && s <= end[holder]
        {
            return Err(VerifyError::SharedRun {
                kind,
                run,
                first: facts.value(holder),
                second: facts.value(value),
            });
        }
        // The value that ends last in the run so far is the one a later value must clear.
        let keeps =
            matches!(live, Some((ls, lr, h)) if (ls, lr) == (kind, run) && end[h] >= end[value]);
        if !keeps {
            live = Some((kind, run, value));
        }
    }
    Ok(())
}

/// The events an event run or value of size `size` holds: none for the idle run.
fn events_in(size: Option<EventCapacity>) -> usize {
    size.map_or(0, EventCapacity::get)
}
