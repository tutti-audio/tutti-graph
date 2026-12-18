//! The verifier's error and the names it uses for the values and ops it refuses.

use crate::graph::MAX_LATENCY;
use crate::kind::ValueKind;
use crate::program::{NodeIndex, OpId};
use crate::wire::NodeKey;
use tutti_graph_node::{EventCapacity, PortKind};

/// Why a draft was refused. A refusal from a compiler is a bug in the compiler.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum VerifyError {
    /// The stages count a different number of tasks than the program holds.
    #[error("the program has {tasks} tasks and the stages count {stages}")]
    TaskCount {
        /// The tasks in the program.
        tasks: usize,
        /// The tasks the stages count.
        stages: usize,
    },
    /// The program's node table is not the keys of the `Graph`'s nodes in order.
    #[error("the program's node table is not the Graph's nodes in key order")]
    NodeTable,
    /// The program's outputs are not the `Graph`'s outputs in key order.
    #[error("the program's outputs are not the Graph's outputs in key order")]
    OutputKeys,
    /// The buffers do not map every value to a buffer.
    #[error("the {kind} buffers map {mapped} values, and the program has {values}")]
    ValueCount {
        /// The kind of the values.
        kind: ValueKind,
        /// How many values the program has.
        values: usize,
        /// How many values the buffers map.
        mapped: usize,
    },
    /// A value is in a buffer that does not exist.
    #[error("{kind} value {value} is in buffer {buffer}, which does not exist")]
    UnknownBuffer {
        /// The kind of the value.
        kind: ValueKind,
        /// The value.
        value: u32,
        /// The buffer.
        buffer: u32,
    },
    /// A value's buffer is not of the value's size.
    #[error("{kind} value {value} has size {expected} and its buffer {buffer} has size {found}")]
    BufferSize {
        /// The kind of the value.
        kind: ValueKind,
        /// The value.
        value: u32,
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
    #[error("{at} names {kind} value {value}, which does not exist")]
    UnknownValue {
        /// The op.
        at: OpId,
        /// The kind of the value.
        kind: ValueKind,
        /// The value.
        value: u32,
    },
    /// An output reads a value the program does not have.
    #[error("the output {output} reads audio value {value}, which does not exist")]
    OutputValue {
        /// The output.
        output: NodeKey,
        /// The audio value.
        value: u32,
    },
    /// An align names a delay the program does not have.
    #[error("{at} names {kind} delay {delay}, which does not exist")]
    UnknownDelay {
        /// The op.
        at: OpId,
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
        first: OpId,
        /// The second align.
        second: OpId,
    },
    /// A `Process` names a node the program's table does not have.
    #[error("{at} processes {node:?}, which is not in the node table")]
    UnknownNode {
        /// The op.
        at: OpId,
        /// The node index.
        node: NodeIndex,
    },
    /// A node has two `Process` ops.
    #[error("the node {node} is processed by {first} and by {second}")]
    DuplicateProcess {
        /// The node.
        node: NodeKey,
        /// The first op.
        first: OpId,
        /// The second op.
        second: OpId,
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
        at: OpId,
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
        at: OpId,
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
        at: OpId,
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
        at: OpId,
        /// The sum of the sources' capacities, `usize::MAX` if it overflows.
        sum: usize,
    },
    /// A join or an align has values of sizes that do not fit.
    #[error("{at}: a {kind} op needs size {expected} and finds {found}")]
    OpSize {
        /// The op.
        at: OpId,
        /// The kind of the op.
        kind: ValueKind,
        /// The size the op needs.
        expected: usize,
        /// The size it finds.
        found: usize,
    },
    /// A value that some op or output reads has no writer.
    #[error("{kind} value {value} has no writer")]
    MissingWriter {
        /// The kind of the value.
        kind: ValueKind,
        /// The value.
        value: u32,
    },
    /// A value has two writers.
    #[error("{kind} value {value} is written by {first} and by {second}")]
    DuplicateWriter {
        /// The kind of the value.
        kind: ValueKind,
        /// The value.
        value: u32,
        /// The first writer.
        first: OpId,
        /// The second writer.
        second: OpId,
    },
    /// A read is not after its write.
    #[error(
        "{reader} reads {kind} value {value} written by {writer}, which does not run before it"
    )]
    ReadOrder {
        /// The kind of the value.
        kind: ValueKind,
        /// The value.
        value: u32,
        /// The op that writes it.
        writer: OpId,
        /// The op that reads it.
        reader: OpId,
    },
    /// Two values live in one stage share a buffer.
    #[error("{kind} values {first} and {second} are live in one stage and share buffer {buffer}")]
    Overlap {
        /// The kind of the buffer.
        kind: ValueKind,
        /// The buffer.
        buffer: u32,
        /// The value that starts first.
        first: u32,
        /// The value whose interval overlaps it.
        second: u32,
    },
}
