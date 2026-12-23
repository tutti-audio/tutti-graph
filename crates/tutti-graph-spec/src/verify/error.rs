//! [`VerifyError`], and the names it uses for the lines and readings it refuses.

use crate::program::ValueId;
use crate::signal::{AudioLineSource, AudioSignal, EventSignal, Signal, SignalKind};
use crate::taskgraph::{OperationId, TaskId};
use crate::wire::{NodeKey, Port};
use core::fmt;
use tutti_buffers::ChannelCount;
use tutti_graph_node::{EventSource, PortKind};
use tutti_units::Samples;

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

/// A value of either signal, as an error names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AnyValueId {
    /// An audio value.
    Audio(ValueId<AudioSignal>),
    /// An event value.
    Event(ValueId<EventSignal>),
}

impl<K: SignalKind> From<ValueId<K>> for AnyValueId {
    fn from(value: ValueId<K>) -> Self {
        match K::SIGNAL {
            Signal::Audio => Self::Audio(ValueId::new(value.get())),
            Signal::Event => Self::Event(ValueId::new(value.get())),
        }
    }
}

impl fmt::Display for AnyValueId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Audio(value) => write!(f, "audio value {}", value.get()),
            Self::Event(value) => write!(f, "event value {}", value.get()),
        }
    }
}

/// What a port or an output reads, as an error names it: a value, or silence of a number of units
/// (channels for audio, none for events).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reading {
    /// The value.
    Value(AnyValueId),
    /// Silence of this many units.
    Silence(u64),
}

impl fmt::Display for Reading {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Value(value) => value.fmt(f),
            Self::Silence(units) => write!(f, "silence of {units} units"),
        }
    }
}

/// Why [`Plan::verify`](crate::Plan::verify) refused a draft. A refusal of a compiler's draft is a
/// bug in the compiler.
///
/// The variants are in the order of the checks: form, order, storage, timing and wiring. A size is
/// counted in units of its signal: channels for audio, event slots for events.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Hash)]
#[non_exhaustive]
pub enum VerifyError {
    /// A task has no operation.
    #[error("{task} has no operation")]
    EmptyTask {
        /// The task.
        task: TaskId,
    },
    /// A task's head is not a node or output of the graph.
    #[error("{task} has the head {node}, which is not a node or output of the graph")]
    UnknownTaskHead {
        /// The task.
        task: TaskId,
        /// The head it names.
        node: NodeKey,
    },
    /// Two tasks have the same head.
    #[error("{first} and {second} both have the head {node}")]
    DuplicateTaskHead {
        /// The head.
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
    #[error("{value} takes {length} units from {offset}, past the arena's {arena_len}")]
    ValueOutsideArena {
        /// The value.
        value: AnyValueId,
        /// Its offset.
        offset: u32,
        /// Its size.
        length: u64,
        /// The length of the arena.
        arena_len: u32,
    },
    /// An operation names a value the program does not have.
    #[error("{operation_id} names {value}, which does not exist")]
    UnknownValue {
        /// The operation.
        operation_id: OperationId,
        /// The value.
        value: AnyValueId,
    },
    /// An output reads a value the program does not have.
    #[error("the output {output} reads {value}, which does not exist")]
    UnknownOutputValue {
        /// The output.
        output: NodeKey,
        /// The value.
        value: ValueId<AudioSignal>,
    },
    /// No operation writes a value.
    #[error("{value} has no writer")]
    MissingWriter {
        /// The value.
        value: AnyValueId,
    },
    /// Two operations write one value.
    #[error("{value} is written by {first} and by {second}")]
    DuplicateWriter {
        /// The value.
        value: AnyValueId,
        /// The first writer.
        first: OperationId,
        /// The second writer.
        second: OperationId,
    },
    /// A `NodeCall` calls a key that is not a node of the graph.
    #[error("{operation_id} calls {node}, which is not a node of the graph")]
    UnknownNode {
        /// The operation.
        operation_id: OperationId,
        /// The key.
        node: NodeKey,
    },
    /// Two `NodeCall` operations call one node.
    #[error("the node {node} is called by {first} and by {second}")]
    DuplicateNodeCall {
        /// The node.
        node: NodeKey,
        /// The first operation.
        first: OperationId,
        /// The second operation.
        second: OperationId,
    },
    /// No `NodeCall` calls a node.
    #[error("no operation calls the node {node}")]
    MissingNodeCall {
        /// The node.
        node: NodeKey,
    },
    /// A `NodeCall` has a different number of ports of a kind than the node's declaration.
    #[error(
        "{operation_id} has {found} {port_kind} ports for {node}, whose declaration has {expected}"
    )]
    NodeCallPortCount {
        /// The operation.
        operation_id: OperationId,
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
    #[error(
        "{operation_id}: {port_kind} port {position} of {node} needs size {expected} and has {found}"
    )]
    NodeCallPortSize {
        /// The operation.
        operation_id: OperationId,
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
        "{operation_id}: {port_kind} port {position} of {node} holds an input of {input} and an output of {output}"
    )]
    InPlaceSize {
        /// The operation.
        operation_id: OperationId,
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
    #[error(
        "the output {output} reads width {}, its port has {}",
        found.count(),
        expected.count()
    )]
    OutputWidth {
        /// The output.
        output: NodeKey,
        /// The port's width.
        expected: ChannelCount,
        /// The width read.
        found: ChannelCount,
    },
    /// A sum, delay or copy writes a value of the wrong size.
    #[error("{operation_id}: a {signal} operation needs size {expected} and finds {found}")]
    OperationSize {
        /// The operation.
        operation_id: OperationId,
        /// The signal.
        signal: Signal,
        /// The size it needs.
        expected: u64,
        /// The size found.
        found: u64,
    },
    /// A delay reads a line the graph does not need.
    #[error("{operation_id} reads {line}, which the graph does not need")]
    UnknownLine {
        /// The operation.
        operation_id: OperationId,
        /// The line.
        line: AnyLineSource,
    },
    /// A delay reads further back than its line holds.
    #[error("{operation_id} reads {length} frames back on {line}, which holds {line_length}")]
    DelayPastLine {
        /// The operation.
        operation_id: OperationId,
        /// The line.
        line: AnyLineSource,
        /// How far back it reads.
        length: Samples,
        /// How far back the line holds.
        line_length: Samples,
    },
    /// Two delays read one line the same length back.
    #[error("{first} and {second} both read {length} frames back on {line}")]
    DuplicateDelay {
        /// The line.
        line: AnyLineSource,
        /// How far back.
        length: Samples,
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
    #[error("{value} is written by {writer} and read by {reader}, which may run first")]
    ReadBeforeWrite {
        /// The value.
        value: AnyValueId,
        /// The writer.
        writer: OperationId,
        /// The reader.
        reader: OperationId,
    },
    /// A delay may run before what feeds its line.
    #[error("{delay} reads {line}, which {feeder} feeds and is not ordered before it")]
    DelayBeforeFeeder {
        /// The line.
        line: AnyLineSource,
        /// The delay.
        delay: OperationId,
        /// What feeds the line.
        feeder: OperationId,
    },
    /// A delay of a draining wire may run at the same time as what feeds its line. Every event it
    /// delivers was fed by an earlier plan, so it may run before or after the feed, but not beside it.
    #[error("{delay} reads {line}, which {feeder} feeds, and no edge orders them")]
    DrainingDelayUnordered {
        /// The line.
        line: AnyLineSource,
        /// The delay.
        delay: OperationId,
        /// What feeds the line.
        feeder: OperationId,
    },
    /// The input of an in-place port is read by an operation not ordered before the call.
    #[error(
        "{operation_id} changes {value} in place, which {reader} reads and does not precede it"
    )]
    InPlaceInputStillRead {
        /// The call.
        operation_id: OperationId,
        /// The value.
        value: AnyValueId,
        /// The other reader.
        reader: OperationId,
    },
    /// The input of an in-place port is a value an output reads after the block.
    #[error("{operation_id} changes {value} in place, which an output reads after the block")]
    InPlaceOnOutput {
        /// The call.
        operation_id: OperationId,
        /// The value.
        value: ValueId<AudioSignal>,
    },
    /// The input of an in-place port is a value that feeds a delay line.
    #[error("{operation_id} changes {value} in place, which feeds {line}")]
    InPlaceOnLine {
        /// The call.
        operation_id: OperationId,
        /// The value.
        value: AnyValueId,
        /// The line.
        line: AnyLineSource,
    },
    /// The input and output of an in-place port are at different offsets.
    #[error("{input} and {output} are one in-place port and are at different offsets")]
    InPlaceOffsets {
        /// The input.
        input: AnyValueId,
        /// The output.
        output: AnyValueId,
    },
    /// Two values share units of an arena and may be live at once.
    #[error("{first} and {second} share units and may be live at once")]
    UnorderedOverlap {
        /// The first value.
        first: AnyValueId,
        /// The second value.
        second: AnyValueId,
    },
    /// A delay the timing needs is not in the draft.
    #[error("no delay of {length} frames on {line}")]
    MissingDelay {
        /// The line.
        line: AnyLineSource,
        /// The length.
        length: Samples,
    },
    /// A delay is in the draft where the timing needs none.
    #[error("{operation_id}: a delay of {length} frames on {line}, which no wire or output needs")]
    ExtraDelay {
        /// The delay.
        operation_id: OperationId,
        /// The line.
        line: AnyLineSource,
        /// The length.
        length: Samples,
    },
    /// A port reads something other than what its wires give.
    #[error(
        "{operation_id}: {port_kind} port {position} of {node} reads {found}, its wires give {expected}"
    )]
    WrongInput {
        /// The call.
        operation_id: OperationId,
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
    #[error("{operation_id}: a sum adds {found:?}, its port's wires give {expected:?}")]
    WrongSumInputs {
        /// The sum.
        operation_id: OperationId,
        /// The values the wires give, in source order.
        expected: Vec<AnyValueId>,
        /// The values the sum adds.
        found: Vec<AnyValueId>,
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
    #[error("{operation_id} is a sum no port reads")]
    UnclaimedSum {
        /// The sum.
        operation_id: OperationId,
    },
    /// A copy that no in-place port reads.
    #[error("{operation_id} is a copy no in-place port reads")]
    UnclaimedCopy {
        /// The copy.
        operation_id: OperationId,
    },
}
