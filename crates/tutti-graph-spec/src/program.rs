//! The program: the ops of one block and the values they read and write.

use crate::signal::{AudioSignal, EventSignal, signal_id};
use crate::wire::{NodeKey, Port, Wire};
use core::fmt;
use tutti_buffers::ChannelCount;
use tutti_graph_node::{Arrival, AudioInput, EventCapacity};
use tutti_units::Samples;

signal_id! {
    /// The id of a value of signal `K`: its position in the program's list of values of that signal.
    ValueId
}

/// A task of a program: its position in the order the tasks run, counted from 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskId(u32);

impl TaskId {
    /// The task numbered `id`.
    #[must_use]
    pub const fn new(id: u32) -> Self {
        Self(id)
    }

    /// The number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// An op of a program, named by its task and its place in the task.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OperationId {
    /// The task that has the op.
    pub task: TaskId,
    /// The op's position in the task.
    pub index: usize,
}

impl fmt::Display for OperationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "op {} of task {}", self.index, self.task)
    }
}

/// Where a delay line sits in the `Graph`: on a wire, or after the sum at an output's input port.
///
/// The delay of an output sits after the sum of the port's wires, so it has no single wire; it is
/// keyed by the port. A delay line carries its contents to a later plan through its site, and no
/// two [`Delay`] ops of a program name one site.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DelaySite {
    /// The delay on this wire.
    Wire(Wire),
    /// The delay after the sum at this audio input port of an output.
    Output(Port<AudioInput>),
}

impl fmt::Display for DelaySite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wire(wire) => write!(f, "wire {wire}"),
            Self::Output(port) => write!(f, "the sum into {port}"),
        }
    }
}

/// A node's one op: call its processor.
///
/// There is one value for each output port, and the buffer of each value comes from the
/// buffers' `buffer_of_value`. An input port reads a value, or the silence buffer if it has no wire.
///
/// The struct is `#[non_exhaustive]`: it is made with [`new`](Self::new).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Process {
    /// The node, by its key.
    pub node: NodeKey,
    /// The node's arrival `a(n)`: the largest accumulated latency over its direct input paths. The
    /// node's output frame is derived from it and the plan's alignment.
    pub arrival: Arrival,
    /// What the audio input ports read and the values the audio output ports write.
    pub audio: PortValues<AudioSignal>,
    /// What the event input ports read and the values the event output ports write.
    pub events: PortValues<EventSignal>,
}

impl Process {
    /// The call of the node `node`, whose arrival is `arrival`, with the `audio` and `events`
    /// values of its ports.
    #[must_use]
    pub const fn new(
        node: NodeKey,
        arrival: Arrival,
        audio: PortValues<AudioSignal>,
        events: PortValues<EventSignal>,
    ) -> Self {
        Self {
            node,
            arrival,
            audio,
            events,
        }
    }
}

/// What a node's ports of one kind are bound to: each input port reads a value, or the silence buffer
/// if it has no wire, and each output port writes a value.
///
/// The struct is `#[non_exhaustive]`: it is made with [`new`](Self::new).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PortValues<K> {
    /// What each input port reads, in port order: a value, or `None` for a port with no wire, which
    /// reads the silence buffer (silence for audio, no events for events).
    pub inputs: Box<[Option<ValueId<K>>]>,
    /// The value of each output port, in port order.
    pub outputs: Box<[ValueId<K>]>,
}

impl<K> PortValues<K> {
    /// The values of `inputs` and `outputs`, each list in port order.
    #[must_use]
    pub fn new(
        inputs: impl IntoIterator<Item = Option<ValueId<K>>>,
        outputs: impl IntoIterator<Item = ValueId<K>>,
    ) -> Self {
        Self {
            inputs: inputs.into_iter().collect(),
            outputs: outputs.into_iter().collect(),
        }
    }
}

/// The sum of several values of one signal into one: audio is added, events are merged.
///
/// The inputs are in the order the sum is taken: by the output port that feeds each, `(key, index)`
/// ascending.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sum<K> {
    /// The values summed, in order.
    pub inputs: Box<[ValueId<K>]>,
    /// The value written.
    pub output: ValueId<K>,
}

/// A delay of one value into another: `output` is `input` shifted by `length` frames.
///
/// The delay line is the op. Its contents carry to a later plan through its `site`, and no other op
/// of the program names that site. The renderer knows no latency figure: the length is the
/// compiler's, at most [`MAX_LATENCY`](crate::MAX_LATENCY).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Delay<K> {
    /// The value read.
    pub input: ValueId<K>,
    /// The value written.
    pub output: ValueId<K>,
    /// Where the delay line sits in the `Graph`.
    pub site: DelaySite,
    /// The delay in frames.
    pub length: Samples,
}

/// One step of a task. An op reads all its inputs, then writes all its outputs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    /// Call a node's processor.
    Process(Process),
    /// Add audio values.
    SumAudio(Sum<AudioSignal>),
    /// Merge event values.
    SumEvents(Sum<EventSignal>),
    /// Delay an audio value.
    DelayAudio(Delay<AudioSignal>),
    /// Delay an event value.
    DelayEvents(Delay<EventSignal>),
}

/// A task: a chain of nodes as a list of ops, run in order on one thread. For each node of the
/// chain in path order it lists the node's delays and sums, then its [`Process`].
///
/// The struct is `#[non_exhaustive]`: it is made with [`new`](Self::new).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Task {
    /// The operations in the order they run.
    pub operations: Box<[Operation]>,
}

impl Task {
    /// A task of the `operations`, in the order they run.
    #[must_use]
    pub fn new(operations: impl IntoIterator<Item = Operation>) -> Self {
        Self {
            operations: operations.into_iter().collect(),
        }
    }
}

/// What a block does, with no memory assigned: the dataflow graph of one block. Its vertices are
/// ops, and an edge is the pair (writer, reader) of one read of a value, so a value read `k` times
/// is `k` edges.
///
/// The tasks are listed in the order they run, so the position of a task is its [`TaskId`]; the
/// draft's stages say where each stage ends. A program holds one [`Process`] for each node of its
/// `Graph` and an entry for each output. A value is written by one op and read by any number.
///
/// The struct is `#[non_exhaustive]`: it is made with [`new`](Self::new).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Program {
    /// The tasks in the order they run: the position of a task is its [`TaskId`].
    pub tasks: Box<[Task]>,
    /// The width of each audio value, by [`ValueId`].
    pub audio_widths: Box<[ChannelCount]>,
    /// The capacity of each event value, by [`ValueId`].
    pub event_capacities: Box<[EventCapacity]>,
    /// What each output reads after the render, in key order: a value, or `None` for the silence
    /// buffer.
    pub output_values: Box<[(NodeKey, Option<ValueId<AudioSignal>>)]>,
}

impl Program {
    /// A program of the `tasks`, the widths of its audio values and the capacities of its event
    /// values, and what each output reads.
    #[must_use]
    pub fn new(
        tasks: impl IntoIterator<Item = Task>,
        audio_widths: impl IntoIterator<Item = ChannelCount>,
        event_capacities: impl IntoIterator<Item = EventCapacity>,
        output_values: impl IntoIterator<Item = (NodeKey, Option<ValueId<AudioSignal>>)>,
    ) -> Self {
        Self {
            tasks: tasks.into_iter().collect(),
            audio_widths: audio_widths.into_iter().collect(),
            event_capacities: event_capacities.into_iter().collect(),
            output_values: output_values.into_iter().collect(),
        }
    }

    /// The task `task`.
    #[must_use]
    pub fn task(&self, task: TaskId) -> Option<&Task> {
        self.tasks.get(task.get() as usize)
    }
}
