//! [`VerifyError`], and the names it uses for the lines and readings it refuses.

use crate::signal::{AudioLineSource, Signal};
use crate::taskgraph::{OperationId, TaskId};
use crate::wire::{NodeKey, Port};
use core::fmt;
use tutti_graph_node::{EventSource, PortKind};

/// What feeds a delay line of either signal, as an error names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AnyLineSource {
    /// An audio line.
    Audio(AudioLineSource),
    /// An event line.
    Event(Port<EventSource>),
}

impl fmt::Display for AnyLineSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Audio(source) => source.fmt(f),
            Self::Event(port) => write!(f, "the line of {port}"),
        }
    }
}

/// What a port or an output reads, as an error names it: a value by its position, or silence of a
/// width (0 for events).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    /// The value at this position.
    Value(u32),
    /// Silence of this width.
    Silence(usize),
}

impl fmt::Display for Reading {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Value(value) => write!(f, "value {value}"),
            Self::Silence(width) => write!(f, "silence of width {width}"),
        }
    }
}

/// Why [`Plan::verify`](crate::Plan::verify) refused a draft. A refusal of a compiler's draft is a
/// bug in the compiler.
///
/// The variants are in the order of the checks: form, order, storage, timing and wiring. A size is
/// counted in units of its signal: channels for audio, event slots for events.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum VerifyError {
    /// A task has no operation.
    #[error("{task} has no operation")]
    EmptyTask {
        /// The task.
        task: TaskId,
    },
    /// A task's source is not a node or output of the graph.
    #[error("{task} has the source {node}, which is not a node or output of the graph")]
    UnknownTaskSource {
        /// The task.
        task: TaskId,
        /// The source it names.
        node: NodeKey,
    },
    /// Two tasks have the same source.
    #[error("{first} and {second} both have the source {node}")]
    DuplicateTaskSource {
        /// The source.
        node: NodeKey,
        /// The first task.
        first: TaskId,
        /// The second task.
        second: TaskId,
    },
    /// The program's outputs are not the graph's outputs in key order.
    #[error("the program's outputs are not the graph's outputs in key order")]
    OutputKeyMismatch,
    /// An arena places a different number of values than the program has.
    #[error("the {signal} arena places {offsets} values, and the program has {values}")]
    ValueOffsetCount {
        /// The signal.
        signal: Signal,
        /// The number of offsets.
        offsets: usize,
        /// The number of values.
        values: usize,
    },
    /// A value runs past the end of its arena.
    #[error(
        "{signal} value {value} takes {length} units from {offset}, past the arena's {arena_len}"
    )]
    ValueOutsideArena {
        /// The signal.
        signal: Signal,
        /// The value.
        value: u32,
        /// Its offset.
        offset: usize,
        /// Its size.
        length: u64,
        /// The length of the arena.
        arena_len: usize,
    },
    /// An operation names a value the program does not have.
    #[error("{at} names {signal} value {value}, which does not exist")]
    UnknownValue {
        /// The operation.
        at: OperationId,
        /// The signal.
        signal: Signal,
        /// The value.
        value: u32,
    },
    /// An output reads a value the program does not have.
    #[error("the output {output} reads audio value {value}, which does not exist")]
    UnknownOutputValue {
        /// The output.
        output: NodeKey,
        /// The value.
        value: u32,
    },
    /// No operation writes a value.
    #[error("{signal} value {value} has no writer")]
    MissingWriter {
        /// The signal.
        signal: Signal,
        /// The value.
        value: u32,
    },
    /// Two operations write one value.
    #[error("{signal} value {value} is written by {first} and by {second}")]
    DuplicateWriter {
        /// The signal.
        signal: Signal,
        /// The value.
        value: u32,
        /// The first writer.
        first: OperationId,
        /// The second writer.
        second: OperationId,
    },
    /// A `Process` calls a key that is not a node of the graph.
    #[error("{at} processes {node}, which is not a node of the graph")]
    UnknownNode {
        /// The operation.
        at: OperationId,
        /// The key.
        node: NodeKey,
    },
    /// Two `Process` operations call one node.
    #[error("the node {node} is processed by {first} and by {second}")]
    DuplicateProcess {
        /// The node.
        node: NodeKey,
        /// The first operation.
        first: OperationId,
        /// The second operation.
        second: OperationId,
    },
    /// No `Process` calls a node.
    #[error("the node {node} has no Process operation")]
    MissingProcess {
        /// The node.
        node: NodeKey,
    },
    /// A `Process` has a different number of ports of a kind than the node's declaration.
    #[error("{at} has {found} {port_kind} ports for {node}, whose declaration has {expected}")]
    ProcessPortCount {
        /// The operation.
        at: OperationId,
        /// The node.
        node: NodeKey,
        /// The kind of port.
        port_kind: PortKind,
        /// The number the declaration has.
        expected: usize,
        /// The number the operation has.
        found: usize,
    },
    /// A port's value has a different size than the port.
    #[error("{at}: {port_kind} port {position} of {node} needs size {expected} and has {found}")]
    ProcessPortSize {
        /// The operation.
        at: OperationId,
        /// The node.
        node: NodeKey,
        /// The kind of port.
        port_kind: PortKind,
        /// The port's position.
        position: usize,
        /// The size the port needs.
        expected: u64,
        /// The size of the value.
        found: u64,
    },
    /// An in-place port holds an input larger than its output: they share one buffer.
    #[error(
        "{at}: {port_kind} port {position} of {node} holds an input of {input} and an output of {output}"
    )]
    InPlaceSize {
        /// The operation.
        at: OperationId,
        /// The node.
        node: NodeKey,
        /// The kind of port.
        port_kind: PortKind,
        /// The port's position.
        position: usize,
        /// The size of the input.
        input: u64,
        /// The size of the output.
        output: u64,
    },
    /// An output reads a value of a different width than its port.
    #[error("the output {output} reads width {found}, its port has {expected}")]
    OutputWidth {
        /// The output.
        output: NodeKey,
        /// The port's width.
        expected: usize,
        /// The width read.
        found: usize,
    },
    /// A sum, delay or copy writes a value of the wrong size.
    #[error("{at}: a {signal} operation needs size {expected} and finds {found}")]
    OperationSize {
        /// The operation.
        at: OperationId,
        /// The signal.
        signal: Signal,
        /// The size it needs.
        expected: u64,
        /// The size found.
        found: u64,
    },
    /// A delay reads a line the graph does not need.
    #[error("{at} reads {line}, which the graph does not need")]
    UnknownLine {
        /// The operation.
        at: OperationId,
        /// The line.
        line: AnyLineSource,
    },
    /// A delay reads further back than its line holds.
    #[error("{at} reads {length} frames back on {line}, which holds {line_length}")]
    TapPastLine {
        /// The operation.
        at: OperationId,
        /// The line.
        line: AnyLineSource,
        /// How far back it reads.
        length: usize,
        /// How far back the line holds.
        line_length: usize,
    },
    /// Two delays read one line the same length back.
    #[error("{first} and {second} both read {length} frames back on {line}")]
    DuplicateTap {
        /// The line.
        line: AnyLineSource,
        /// How far back.
        length: usize,
        /// The first delay.
        first: OperationId,
        /// The second delay.
        second: OperationId,
    },
    /// Two sums fill one sink.
    #[error("{first} and {second} are both the {signal} sum of one port")]
    DuplicateSum {
        /// The signal.
        signal: Signal,
        /// The first sum.
        first: OperationId,
        /// The second sum.
        second: OperationId,
    },
    /// A value is read by an operation no edge orders after its writer.
    #[error(
        "{signal} value {value} is written by {writer} and read by {reader}, which may run first"
    )]
    ReadBeforeWrite {
        /// The signal.
        signal: Signal,
        /// The value.
        value: u32,
        /// The writer.
        writer: OperationId,
        /// The reader.
        reader: OperationId,
    },
    /// A delay may run before what feeds its line.
    #[error("{tap} reads {line}, which {feeder} feeds and is not ordered before it")]
    TapBeforeFeeder {
        /// The line.
        line: AnyLineSource,
        /// The delay.
        tap: OperationId,
        /// What feeds the line.
        feeder: OperationId,
    },
    /// The input of an in-place port is read by an operation not ordered before the call.
    #[error(
        "{at} changes {signal} value {value} in place, which {reader} reads and does not precede it"
    )]
    InPlaceInputStillRead {
        /// The call.
        at: OperationId,
        /// The signal.
        signal: Signal,
        /// The value.
        value: u32,
        /// The other reader.
        reader: OperationId,
    },
    /// The input of an in-place port is a value an output reads after the block.
    #[error("{at} changes audio value {value} in place, which an output reads after the block")]
    InPlaceOnOutput {
        /// The call.
        at: OperationId,
        /// The value.
        value: u32,
    },
    /// The input of an in-place port is a value that feeds a delay line.
    #[error("{at} changes {signal} value {value} in place, which feeds {line}")]
    InPlaceOnLine {
        /// The call.
        at: OperationId,
        /// The signal.
        signal: Signal,
        /// The value.
        value: u32,
        /// The line.
        line: AnyLineSource,
    },
    /// The input and output of an in-place port are at different offsets.
    #[error(
        "{signal} values {input} and {output} are one in-place port and are at different offsets"
    )]
    InPlaceOffsets {
        /// The signal.
        signal: Signal,
        /// The input.
        input: u32,
        /// The output.
        output: u32,
    },
    /// Two values share units of an arena and may be live at once.
    #[error("{signal} values {first} and {second} share units and may be live at once")]
    UnorderedOverlap {
        /// The signal.
        signal: Signal,
        /// The first value.
        first: u32,
        /// The second value.
        second: u32,
    },
    /// A delay the timing needs is not in the draft.
    #[error("no delay of {length} frames on {line}")]
    MissingDelay {
        /// The line.
        line: AnyLineSource,
        /// The length.
        length: usize,
    },
    /// A delay is in the draft where the timing needs none.
    #[error("{at}: a delay of {length} frames on {line}, which no wire or output needs")]
    ExtraDelay {
        /// The delay.
        at: OperationId,
        /// The line.
        line: AnyLineSource,
        /// The length.
        length: usize,
    },
    /// A port reads something other than what its wires give.
    #[error("{at}: {port_kind} port {position} of {node} reads {found}, its wires give {expected}")]
    WrongInput {
        /// The call.
        at: OperationId,
        /// The node.
        node: NodeKey,
        /// The kind of port.
        port_kind: PortKind,
        /// The port's position.
        position: usize,
        /// What its wires give.
        expected: Reading,
        /// What it reads.
        found: Reading,
    },
    /// An output reads something other than what its wires give.
    #[error("the output {output} reads {found}, its wires give {expected}")]
    WrongOutput {
        /// The output.
        output: NodeKey,
        /// What its wires give.
        expected: Reading,
        /// What it reads.
        found: Reading,
    },
    /// A sum adds other values than its port's wires give, or in another order.
    #[error("{at}: a {signal} sum adds values {found:?}, its port's wires give {expected:?}")]
    WrongSumInputs {
        /// The sum.
        at: OperationId,
        /// The signal.
        signal: Signal,
        /// The values the wires give, in source order.
        expected: Vec<u32>,
        /// The values the sum adds.
        found: Vec<u32>,
    },
    /// A port with several wires has no sum.
    #[error("{port_kind} port {position} of {node} has several wires and no sum")]
    MissingSum {
        /// The node or output.
        node: NodeKey,
        /// The kind of port.
        port_kind: PortKind,
        /// The port's position.
        position: usize,
    },
    /// A sum that no port reads.
    #[error("{at} is a sum no port reads")]
    UnclaimedSum {
        /// The sum.
        at: OperationId,
    },
    /// A copy that no in-place port reads.
    #[error("{at} is a copy no in-place port reads")]
    UnclaimedCopy {
        /// The copy.
        at: OperationId,
    },
}
