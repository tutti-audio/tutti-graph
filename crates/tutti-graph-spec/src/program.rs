//! The program: the ops one block runs and the values they read and write.

use crate::key::{AudioWire, EventWire, NodeKey, Port};
use core::fmt;
use core::hash::Hash;
use core::marker::PhantomData;
use tutti_buffers::ChannelCount;
use tutti_graph_node::{
    Arrival, AudioInput, AudioOutput, EventCapacity, EventInput, EventOutput, PortIndex,
};
use tutti_graph_pool::TaskId;
use tutti_units::Samples;

mod sealed {
    /// The private half of [`Kind`](super::Kind): only this crate names a kind.
    pub trait Sealed {}
}

/// The two kinds of value as a run-time value: audio and event.
///
/// [`Kind::KIND`] gives the one of a kind type; a [`ValueRef`](crate::ValueRef) and the errors of
/// the verifier name a kind by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ValueKind {
    /// Audio values.
    Audio,
    /// Event values.
    Event,
}

impl fmt::Display for ValueKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Audio => "audio",
            Self::Event => "event",
        })
    }
}

/// The two kinds of value as types: [`Audio`] and [`Event`].
///
/// A kind fixes what the size of a value, the key of a delay and the indexes of its ports are. The trait is sealed: only
/// those two types implement it.
///
/// ```compile_fail
/// use tutti_graph_spec::Kind;
///
/// #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
/// enum Mine {}
///
/// impl Kind for Mine {
///     const KIND: tutti_graph_spec::ValueKind = tutti_graph_spec::ValueKind::Audio;
///     type Size = usize;
///     type DelayKey = usize;
///     type Out = tutti_graph_node::AudioOutput;
///     type In = tutti_graph_node::AudioInput;
/// }
/// ```
pub trait Kind: sealed::Sealed + Copy + fmt::Debug + Eq + Ord + Hash + 'static {
    /// This kind as a run-time value.
    const KIND: ValueKind;
    /// The size of a value and of a buffer: a width in channels or a capacity in events, where `None`
    /// is no event (the idle buffer).
    type Size: Copy + fmt::Debug + Eq + Ord + Hash;
    /// What names a delay of the kind.
    type DelayKey: Copy + fmt::Debug + Eq + Ord + Hash;
    /// The index of an output port of the kind.
    type Out: PortIndex;
    /// The index of an input port of the kind.
    type In: PortIndex;
}

/// The kind of an audio value: a block of channels. It has no value; it only names the kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Audio {}

/// The kind of an event value: the events of a block. It has no value; it only names the kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Event {}

impl sealed::Sealed for Audio {}

impl sealed::Sealed for Event {}

impl Kind for Audio {
    const KIND: ValueKind = ValueKind::Audio;
    type Size = ChannelCount;
    type DelayKey = AudioDelayKey;
    type Out = AudioOutput;
    type In = AudioInput;
}

impl Kind for Event {
    const KIND: ValueKind = ValueKind::Event;
    type Size = Option<EventCapacity>;
    type DelayKey = EventWire;
    type Out = EventOutput;
    type In = EventInput;
}

/// Defines an index newtype over `u32`, generic over a [`Kind`]. A derive cannot do it: it would
/// bound the phantom kind by each trait, which `Kind` already implies, so the macro only saves
/// writing the same body three times.
macro_rules! kind_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name<K>(u32, PhantomData<fn() -> K>);

        impl<K> $name<K> {
            /// The id numbered `index`.
            #[must_use]
            pub const fn new(index: u32) -> Self {
                Self(index, PhantomData)
            }

            /// The number.
            #[must_use]
            pub const fn get(self) -> u32 {
                self.0
            }
        }
    };
}

kind_id! {
    /// The id of a value of kind `K`: its position in the program's list of values of that kind.
    ValueId
}
kind_id! {
    /// The id of a buffer of kind `K`: its position in the arena of that kind. Buffer 0 is the idle buffer.
    BufferId
}
kind_id! {
    /// The id of a delay of kind `K`: its position in the program's list of delays of that kind.
    DelayId
}

/// The index of a node among the `Spec`'s nodes in key order: the rank of its key. Outputs have no
/// index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeIndex(u32);

impl NodeIndex {
    /// The index `index`.
    #[must_use]
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    /// The number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

/// The sizes of the values of one kind, indexed by [`ValueId`].
///
/// The struct is `#[non_exhaustive]`: it is made with [`new`](Self::new).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Values<K: Kind> {
    /// The size of each value: a width for audio, a capacity for events.
    pub sizes: Box<[K::Size]>,
}

impl<K: Kind> Values<K> {
    /// Values of the given sizes, numbered in order.
    pub fn new(sizes: impl IntoIterator<Item = K::Size>) -> Self {
        Self {
            sizes: sizes.into_iter().collect(),
        }
    }

    /// The number of values.
    #[must_use]
    pub fn len(&self) -> usize {
        self.sizes.len()
    }

    /// Whether there is no value.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sizes.is_empty()
    }

    /// The size of `value`, or `None` past the last value.
    #[must_use]
    pub fn size(&self, value: ValueId<K>) -> Option<K::Size> {
        self.sizes.get(value.0 as usize).copied()
    }
}

/// What an input port reads: the idle buffer, or the value of an op.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Input<K> {
    /// The port has no wire and reads the arena's idle buffer: silence for audio, no events.
    Idle,
    /// The port reads this value.
    Value(ValueId<K>),
}

/// What names an audio delay: a wire, or the input port of an output.
///
/// The delay of an output sits after the join of the port's wires, so it has no single wire; it is
/// keyed by the port.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AudioDelayKey {
    /// The delay on this wire.
    Wire(AudioWire),
    /// The delay after the join at this input port of an output.
    Output(Port<AudioInput>),
}

/// A delay line: what names it and its length in frames, at most [`MAX_LATENCY`](crate::MAX_LATENCY).
///
/// The renderer knows no latency figure: the length is the compiler's. A delay carries its contents
/// to a later plan through its key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Delay<K: Kind> {
    /// What the delay is keyed by.
    pub key: K::DelayKey,
    /// The delay in frames.
    pub len: Samples,
}

/// The values and the delays of one kind in a program.
///
/// The struct is `#[non_exhaustive]`: it is made with [`new`](Self::new).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Tables<K: Kind> {
    /// The sizes of the values.
    pub values: Values<K>,
    /// The delays, sorted by key.
    pub delays: Box<[Delay<K>]>,
}

impl<K: Kind> Tables<K> {
    /// Tables of `values` and the `delays`, which are sorted by key.
    #[must_use]
    pub fn new(values: Values<K>, delays: impl IntoIterator<Item = Delay<K>>) -> Self {
        Self {
            values,
            delays: delays.into_iter().collect(),
        }
    }

    /// The id of the delay keyed by `key`.
    #[must_use]
    pub fn delay_of(&self, key: &K::DelayKey) -> Option<DelayId<K>> {
        let at = self.delays.binary_search_by(|d| d.key.cmp(key)).ok()?;
        Some(DelayId::new(u32::try_from(at).ok()?))
    }
}

/// A node's one op: call its processor.
///
/// There is one value for each output port, and the buffer of each value comes from the arena's
/// `of_value`. An input port reads a value or the idle buffer.
///
/// The struct is `#[non_exhaustive]`: it is made with [`new`](Self::new).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Process {
    /// The node, by its index in the program's node table.
    pub node: NodeIndex,
    /// The node's arrival `a(n)`: the largest accumulated latency over its direct input paths. The
    /// node's output frame is derived from it and the plan's alignment.
    pub arrival: Arrival,
    /// What the audio input ports read and the values the audio output ports write.
    pub audio: Bindings<Audio>,
    /// What the event input ports read and the values the event output ports write.
    pub events: Bindings<Event>,
}

impl Process {
    /// The call of the node `node`, whose arrival is `arrival`, with the `audio` and `events`
    /// bindings of its ports.
    #[must_use]
    pub const fn new(
        node: NodeIndex,
        arrival: Arrival,
        audio: Bindings<Audio>,
        events: Bindings<Event>,
    ) -> Self {
        Self {
            node,
            arrival,
            audio,
            events,
        }
    }
}

/// What a node's ports of one kind are bound to: the input ports read a value or the idle buffer, and
/// each output port writes a value.
///
/// The struct is `#[non_exhaustive]`: it is made with [`new`](Self::new).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Bindings<K> {
    /// What each input port reads, in port order.
    pub inputs: Box<[Input<K>]>,
    /// The value of each output port, in port order.
    pub outputs: Box<[ValueId<K>]>,
}

impl<K> Bindings<K> {
    /// The bindings of `inputs` and `outputs`, each list in port order.
    #[must_use]
    pub fn new(
        inputs: impl IntoIterator<Item = Input<K>>,
        outputs: impl IntoIterator<Item = ValueId<K>>,
    ) -> Self {
        Self {
            inputs: inputs.into_iter().collect(),
            outputs: outputs.into_iter().collect(),
        }
    }
}

/// The sum of several values of one kind into one: audio is added, events are merged.
///
/// The sources are in the order the sum is taken: by source port `(key, index)` ascending.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Join<K> {
    /// The values summed, in order.
    pub sources: Box<[ValueId<K>]>,
    /// The value written.
    pub out: ValueId<K>,
}

/// A delay of one value into another: `out` is `source` shifted by the delay's length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Align<K> {
    /// The value read.
    pub source: ValueId<K>,
    /// The value written.
    pub out: ValueId<K>,
    /// The delay line that holds the frames in flight.
    pub delay: DelayId<K>,
}

/// One step of a task. An op reads all its inputs, then writes all its outputs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    /// Call a node's processor.
    Process(Process),
    /// Sum audio values.
    JoinAudio(Join<Audio>),
    /// Merge event values.
    JoinEvents(Join<Event>),
    /// Delay an audio value.
    AlignAudio(Align<Audio>),
    /// Delay an event value.
    AlignEvents(Align<Event>),
}

/// A task: a chain of nodes as a list of ops, run in order on one thread. For each node of the
/// chain in path order it lists the node's aligns and joins, then its [`Process`].
///
/// The struct is `#[non_exhaustive]`: it is made with [`new`](Self::new).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Task {
    /// The ops in the order they run.
    pub ops: Box<[Op]>,
}

impl Task {
    /// A task of the ops `ops`, in the order they run.
    #[must_use]
    pub fn new(ops: impl IntoIterator<Item = Op>) -> Self {
        Self {
            ops: ops.into_iter().collect(),
        }
    }
}

/// What a block runs, with no memory assigned.
///
/// The tasks are listed in the order they run, so the position of a task is its [`TaskId`]; the
/// schedule says where each stage ends.
/// A program holds one [`Process`] for each node of its `Spec` and an entry for each output.
///
/// The struct is `#[non_exhaustive]`: it is made with [`new`](Self::new).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Program {
    /// The keys of the nodes in order: the index of a node is its position here.
    pub nodes: Box<[NodeKey]>,
    /// The tasks in the order they run: the position of a task is its [`TaskId`].
    pub tasks: Box<[Task]>,
    /// The audio values and delays.
    pub audio: Tables<Audio>,
    /// The event values and delays.
    pub events: Tables<Event>,
    /// What each output reads after the render, in key order.
    pub outputs: Box<[(NodeKey, Input<Audio>)]>,
}

impl Program {
    /// A program of the node table `nodes`, the `tasks`, the `audio` and `events` tables, and what
    /// each output reads.
    #[must_use]
    pub fn new(
        nodes: impl IntoIterator<Item = NodeKey>,
        tasks: impl IntoIterator<Item = Task>,
        audio: Tables<Audio>,
        events: Tables<Event>,
        outputs: impl IntoIterator<Item = (NodeKey, Input<Audio>)>,
    ) -> Self {
        Self {
            nodes: nodes.into_iter().collect(),
            tasks: tasks.into_iter().collect(),
            audio,
            events,
            outputs: outputs.into_iter().collect(),
        }
    }

    /// The index of the node `key`.
    #[must_use]
    pub fn node_of(&self, key: NodeKey) -> Option<NodeIndex> {
        let at = self.nodes.binary_search(&key).ok()?;
        Some(NodeIndex(u32::try_from(at).ok()?))
    }

    /// The task `task`.
    #[must_use]
    pub fn task(&self, task: TaskId) -> Option<&Task> {
        self.tasks.get(task.get() as usize)
    }
}
