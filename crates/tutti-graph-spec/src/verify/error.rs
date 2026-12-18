//! The verifier's error and the names it uses for the values and ops it refuses.

use crate::program::{DelaySite, OperationId};
use crate::signal::Signal;
use crate::wire::NodeKey;
use tutti_graph_node::{EventCapacity, PortKind};

/// Why a draft was refused. A refusal from a compiler is a bug in the compiler.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum VerifyError {
    /// The stages count a different number of tasks than the program holds.
    #[error("the program has {program_tasks} tasks and the stages count {stage_tasks}")]
    TaskCountMismatch {
        /// The tasks in the program.
        program_tasks: usize,
        /// The tasks the stages count.
        stage_tasks: usize,
    },
    /// The program's outputs are not the `Graph`'s outputs in key order.
    #[error("the program's outputs are not the Graph's outputs in key order")]
    OutputKeyMismatch,
    /// The buffers do not map every value to a buffer.
    #[error("the {signal} buffers map {buffer_entries} values, and the program has {values}")]
    ValueBufferCount {
        /// The signal of the values.
        signal: Signal,
        /// How many values the program has.
        values: usize,
        /// How many values the buffers map.
        buffer_entries: usize,
    },
    /// A value is in a buffer that does not exist.
    #[error("{signal} value {value} is in buffer {buffer}, which does not exist")]
    UnknownBuffer {
        /// The signal of the value.
        signal: Signal,
        /// The value.
        value: u32,
        /// The buffer.
        buffer: u32,
    },
    /// A value's buffer is not of the value's size.
    #[error("{signal} value {value} has size {expected} and its buffer {buffer} has size {found}")]
    BufferSize {
        /// The signal of the value.
        signal: Signal,
        /// The value.
        value: u32,
        /// The buffer.
        buffer: u32,
        /// The size of the value.
        expected: usize,
        /// The size of the buffer.
        found: usize,
    },
    /// An op names a value the program does not have.
    #[error("{at} names {signal} value {value}, which does not exist")]
    UnknownValue {
        /// The op.
        at: OperationId,
        /// The signal of the value.
        signal: Signal,
        /// The value.
        value: u32,
    },
    /// An output reads a value the program does not have.
    #[error("the output {output} reads audio value {value}, which does not exist")]
    UnknownOutputValue {
        /// The output.
        output: NodeKey,
        /// The audio value.
        value: u32,
    },
    /// A delay op is at a site the `Graph` does not have for its signal: a wire of the other signal or
    /// that is absent, or an input port that is not an output's.
    #[error("{at} delays at a site the Graph does not have for its kind")]
    UnknownDelaySite {
        /// The op.
        at: OperationId,
    },
    /// Two delay ops are at one site.
    #[error("{first} and {second} both delay at {site}: a delay line has one op")]
    DuplicateDelaySite {
        /// The site.
        site: DelaySite,
        /// The first op.
        first: OperationId,
        /// The second op.
        second: OperationId,
    },
    /// A `Process` names a key that is not a node of the `Graph`: an output, or no key at all.
    #[error("{at} processes {node}, which is not a node of the Graph")]
    UnknownNode {
        /// The op.
        at: OperationId,
        /// The key the op names.
        node: NodeKey,
    },
    /// A node has two `Process` ops.
    #[error("the node {node} is processed by {first} and by {second}")]
    DuplicateProcess {
        /// The node.
        node: NodeKey,
        /// The first op.
        first: OperationId,
        /// The second op.
        second: OperationId,
    },
    /// A node has no `Process` op.
    #[error("the node {node} has no Process op")]
    MissingProcess {
        /// The node.
        node: NodeKey,
    },
    /// A `Process` has a different number of ports of a kind than the declaration.
    #[error("{at} has {found} {port_kind} ports for {node}, whose declaration has {expected}")]
    ProcessPortCount {
        /// The op.
        at: OperationId,
        /// The node.
        node: NodeKey,
        /// The kind of port.
        port_kind: PortKind,
        /// The count in the declaration.
        expected: usize,
        /// The count in the op.
        found: usize,
    },
    /// A port's value is not of the size the declaration states.
    #[error(
        "{at}: the {port_kind} port {position} of node {node} has size {found}, the declaration states {expected}"
    )]
    ProcessPortBufferSize {
        /// The op.
        at: OperationId,
        /// The node.
        node: NodeKey,
        /// The kind of the port.
        port_kind: PortKind,
        /// The position of the port.
        position: usize,
        /// The size in the declaration: a width or a capacity.
        expected: usize,
        /// The size of the value.
        found: usize,
    },
    /// An input port with no wire reads a silence buffer narrower than the port.
    #[error(
        "{at}: the silence buffer has width {silence_width} and the input port {position} of node {node} needs {expected}"
    )]
    SilenceWidth {
        /// The op.
        at: OperationId,
        /// The node.
        node: NodeKey,
        /// The position of the input port.
        position: usize,
        /// The width of the port.
        expected: usize,
        /// The width of the silence buffer.
        silence_width: usize,
    },
    /// An output reads a value or the silence buffer of the wrong width.
    #[error(
        "the output {output} has width {expected} and reads a value or the silence buffer of width {found}"
    )]
    OutputBufferSize {
        /// The output.
        output: NodeKey,
        /// The width of the output.
        expected: usize,
        /// The width it reads.
        found: usize,
    },
    /// An event sum's inputs hold more events together than an [`EventCapacity`] can.
    #[error("{at}: the inputs of an event sum hold {total_events} events, at most {} fit", EventCapacity::MAX.get())]
    EventSumCapacity {
        /// The op.
        at: OperationId,
        /// The sum of the inputs' capacities, `usize::MAX` if it overflows.
        total_events: usize,
    },
    /// A sum or a delay has values of sizes that do not fit.
    #[error("{at}: a {signal} op needs size {expected} and finds {found}")]
    OperationBufferSize {
        /// The op.
        at: OperationId,
        /// The signal of the op.
        signal: Signal,
        /// The size the op needs.
        expected: usize,
        /// The size it finds.
        found: usize,
    },
    /// A value that some op or output reads has no writer.
    #[error("{signal} value {value} has no writer")]
    MissingWriter {
        /// The signal of the value.
        signal: Signal,
        /// The value.
        value: u32,
    },
    /// A value has two writers.
    #[error("{signal} value {value} is written by {first} and by {second}")]
    DuplicateWriter {
        /// The signal of the value.
        signal: Signal,
        /// The value.
        value: u32,
        /// The first writer.
        first: OperationId,
        /// The second writer.
        second: OperationId,
    },
    /// A read is not after its write.
    #[error(
        "{reader} reads {signal} value {value} written by {writer}, which does not run before it"
    )]
    ReadBeforeWrite {
        /// The signal of the value.
        signal: Signal,
        /// The value.
        value: u32,
        /// The op that writes it.
        writer: OperationId,
        /// The op that reads it.
        reader: OperationId,
    },
    /// Two values live in one stage share a buffer.
    #[error("{signal} values {first} and {second} are live in one stage and share buffer {buffer}")]
    BufferOverlap {
        /// The signal of the buffer.
        signal: Signal,
        /// The buffer.
        buffer: u32,
        /// The value that starts first.
        first: u32,
        /// The value whose interval overlaps it.
        second: u32,
    },
    /// A `Process` has an arrival other than its node's in the `Graph`.
    #[error("{at}: node {node} arrives after {found} frames and the Graph gives {expected}")]
    ProcessArrival {
        /// The op.
        at: OperationId,
        /// The node.
        node: NodeKey,
        /// The arrival in frames the `Graph`'s declarations and wires give.
        expected: usize,
        /// The arrival in frames the op holds.
        found: usize,
    },
    /// A delay op has a length other than the one its site needs.
    #[error("{at}: a delay of {found} frames where its site needs {expected}")]
    DelayLength {
        /// The op.
        at: OperationId,
        /// The length in frames the site needs: for a wire, the gap between the sink's arrival and
        /// the source's arrival plus its latency; for an output, the alignment less the output's
        /// arrival.
        expected: usize,
        /// The length in frames the op holds.
        found: usize,
    },
    /// The draft's alignment is not the largest arrival over the `Graph`'s outputs.
    #[error("the draft aligns the outputs to {found} frames and the Graph gives {expected}")]
    OutputAlignment {
        /// The alignment in frames the `Graph` gives.
        expected: usize,
        /// The alignment in frames the draft holds.
        found: usize,
    },
    /// A site that needs a delay has no delay op.
    #[error("no delay op at {site}, which needs {length} frames")]
    MissingDelay {
        /// The site.
        site: DelaySite,
        /// The length in frames the site needs.
        length: usize,
    },
    /// A delay op is at a site that needs no delay.
    #[error("{at}: a delay op at {site}, which needs none")]
    UnneededDelay {
        /// The op.
        at: OperationId,
        /// The site.
        site: DelaySite,
    },
}
