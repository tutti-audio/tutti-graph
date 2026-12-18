//! The verifier's error and the names it uses for the values and ops it refuses.

use crate::graph::MAX_LATENCY;
use crate::kind::ValueKind;
use crate::program::NodeIndex;
use crate::wire::NodeKey;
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

/// Why a plan was refused. A refusal from a compiler is a bug in the compiler.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum VerifyError {
    /// The schedule counts a different number of tasks than the program holds.
    #[error("the program has {program} tasks and the schedule counts {schedule}")]
    TaskCount {
        /// The tasks in the program.
        program: usize,
        /// The tasks the schedule counts.
        schedule: usize,
    },
    /// The program's node table is not the keys of the `Graph`'s nodes in order.
    #[error("the program's node table is not the Graph's nodes in key order")]
    NodeTable,
    /// The program's outputs are not the `Graph`'s outputs in key order.
    #[error("the program's outputs are not the Graph's outputs in key order")]
    OutputTable,
    /// An arena has no buffer, so no idle buffer.
    #[error("the {kind} arena has no idle buffer")]
    NoIdleBuffer {
        /// The kind of the arena.
        kind: ValueKind,
    },
    /// An arena does not map every value to a buffer.
    #[error("the {kind} arena maps {mapped} values, and the program has {values}")]
    ArenaLength {
        /// The kind of the arena.
        kind: ValueKind,
        /// How many values the program has.
        values: usize,
        /// How many values the arena maps.
        mapped: usize,
    },
    /// A value is in a buffer that does not exist.
    #[error("{value} is in buffer {buffer}, which does not exist")]
    UnknownBuffer {
        /// The value.
        value: ValueRef,
        /// The buffer.
        buffer: u32,
    },
    /// A value's buffer is not of the value's size.
    #[error("{value} has size {expected} and its buffer {buffer} has size {found}")]
    BufferSize {
        /// The value.
        value: ValueRef,
        /// The buffer.
        buffer: u32,
        /// The size of the value.
        expected: usize,
        /// The size of the buffer.
        found: usize,
    },
    /// A delay table is not sorted by key with no repeat.
    #[error("the {kind} delays are not sorted by key without repeats")]
    DelayTable {
        /// The kind of the delays.
        kind: ValueKind,
    },
    /// A delay is keyed by a wire or an output port the `Graph` does not have.
    #[error("{kind} delay {delay} is keyed by a wire or port the Graph does not have")]
    UnknownDelayKey {
        /// The kind of the delay.
        kind: ValueKind,
        /// The delay.
        delay: u32,
    },
    /// A delay is longer than [`MAX_LATENCY`]: a backstop, since no edit of a `Graph` can lead to one.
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
    #[error(
        "{at}: the {kind} port {position} of node {node} has size {found}, the declaration states {expected}"
    )]
    PortSize {
        /// The op.
        at: OpAt,
        /// The node.
        node: NodeKey,
        /// The kind of the port.
        kind: PortKind,
        /// The position of the port.
        position: usize,
        /// The size in the declaration: a width or a capacity.
        expected: usize,
        /// The size of the value.
        found: usize,
    },
    /// An input port with no wire reads an idle buffer narrower than the port.
    #[error(
        "{at}: the idle audio buffer has width {idle} and the input port {position} of node {node} needs {expected}"
    )]
    IdleWidth {
        /// The op.
        at: OpAt,
        /// The node.
        node: NodeKey,
        /// The position of the input port.
        position: usize,
        /// The width of the port.
        expected: usize,
        /// The width of the idle buffer.
        idle: usize,
    },
    /// An output reads a value or the idle buffer of the wrong width.
    #[error(
        "the output {output} has width {expected} and reads a value or the idle buffer of width {found}"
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
    /// A value is in the idle buffer.
    #[error("{value} is in the idle buffer")]
    ValueInIdleBuffer {
        /// The value.
        value: ValueRef,
    },
    /// Two values live in one stage share a buffer.
    #[error("{first} and {second} are live in one stage and share buffer {buffer}")]
    SharedBuffer {
        /// The kind of the buffer.
        kind: ValueKind,
        /// The buffer.
        buffer: u32,
        /// The value that starts first.
        first: ValueRef,
        /// The value whose interval overlaps it.
        second: ValueRef,
    },
}
