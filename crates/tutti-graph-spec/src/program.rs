//! A [`Program`]: what one block does, as operations over values, with no memory assigned.
//!
//! A *value* is what one operation writes in a block: an audio buffer of some channels or a list of
//! events of some rate. It has one writer and any number of readers. An operation is one of:
//!
//! - a [`NodeCall`], which calls one node over the values of its ports;
//! - a [`Sum`], which adds the audio values (or merges the event values) the wires bring into one
//!   sink, in source order;
//! - a [`Delay`], which reads a delay line a length back;
//! - a [`ValueCopy`], which copies a value or the silence into a new value, for an in-place port
//!   whose input is still read elsewhere or has no wire.

use crate::signal::{AudioSignal, EventSignal, SignalKind};
use crate::wire::NodeKey;
use core::fmt;
use core::marker::PhantomData;
use tutti_units::Samples;

/// A value of signal `K`: its position in the program's list of values of that signal.
pub struct ValueId<K>(u32, PhantomData<fn() -> K>);

impl<K> ValueId<K> {
    /// The value at position `index`.
    #[must_use]
    pub const fn new(index: u32) -> Self {
        Self(index, PhantomData)
    }

    /// The value at `position` in its list, or the last id there can be when `position` is past `u32::MAX`: `draft`
    /// refuses a program with that many values before any id is used.
    #[must_use]
    pub fn from_position(position: usize) -> Self {
        Self::new(u32::try_from(position).unwrap_or(u32::MAX))
    }

    /// The position of the value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

// By hand: a derive would bound `K`, which is only a name.
impl<K> Clone for ValueId<K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K> Copy for ValueId<K> {}

impl<K> PartialEq for ValueId<K> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl<K> Eq for ValueId<K> {}

impl<K> PartialOrd for ValueId<K> {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl<K> Ord for ValueId<K> {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.0.cmp(&other.0)
    }
}

impl<K> core::hash::Hash for ValueId<K> {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl<K> fmt::Debug for ValueId<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ValueId({})", self.0)
    }
}

impl<K> fmt::Display for ValueId<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "value {}", self.0)
    }
}

/// The size of every value of signal `K`, by position.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct ValueSizes<K: SignalKind>(Box<[K::Size]>);

impl<K: SignalKind> ValueSizes<K> {
    /// The sizes in order: the first is value 0's.
    #[must_use]
    pub fn new(sizes: impl IntoIterator<Item = K::Size>) -> Self {
        Self(sizes.into_iter().collect())
    }

    /// The size of `value`, or `None` past the last value.
    #[must_use]
    pub fn get(&self, value: ValueId<K>) -> Option<K::Size> {
        self.0.get(value.get() as usize).copied()
    }

    /// The number of values.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there is no value.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The sizes in order.
    pub fn iter(
        &self,
    ) -> impl ExactSizeIterator<Item = K::Size> + DoubleEndedIterator + core::iter::FusedIterator + '_
    {
        self.0.iter().copied()
    }
}

impl<K: SignalKind> FromIterator<K::Size> for ValueSizes<K> {
    fn from_iter<I: IntoIterator<Item = K::Size>>(sizes: I) -> Self {
        Self::new(sizes)
    }
}

impl<'a, K: SignalKind> IntoIterator for &'a ValueSizes<K> {
    type Item = K::Size;
    type IntoIter = core::iter::Copied<core::slice::Iter<'a, K::Size>>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter().copied()
    }
}

/// What a port reads: a value, or the silence of a port with no wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Input<K: SignalKind> {
    /// The value, which an earlier operation wrote.
    Value(ValueId<K>),
    /// Silence of this size: zeros for audio, no event for events.
    Silence(K::Silence),
}

/// The values of an in-place port: the one it holds on entry and the one it holds after the call.
///
/// The two are one buffer: they are *tied*, and the storage places them at one offset. So the
/// input is consumed: nothing reads it after the call. A port with no wire, or one whose input is
/// still read elsewhere, gets its input from a [`ValueCopy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InPlace<K: SignalKind> {
    /// The value the port holds when the node is called.
    pub input: ValueId<K>,
    /// The value the port holds after the call.
    pub output: ValueId<K>,
}

/// The values of a node call's ports of one signal, each list in the order of the node's declaration.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct PortValues<K: SignalKind> {
    /// What each input port reads.
    pub inputs: Box<[Input<K>]>,
    /// What each output port writes.
    pub outputs: Box<[ValueId<K>]>,
    /// What each in-place port holds on entry and after the call.
    pub in_place: Box<[InPlace<K>]>,
}

impl<K: SignalKind> PortValues<K> {
    /// The values of the input, output and in-place ports, in declaration order.
    #[must_use]
    pub fn new(
        inputs: impl IntoIterator<Item = Input<K>>,
        outputs: impl IntoIterator<Item = ValueId<K>>,
        in_place: impl IntoIterator<Item = InPlace<K>>,
    ) -> Self {
        Self {
            inputs: inputs.into_iter().collect(),
            outputs: outputs.into_iter().collect(),
            in_place: in_place.into_iter().collect(),
        }
    }
}

/// A call of one node over the values of its ports.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NodeCall {
    /// The node called.
    pub node: NodeKey,
    /// The values of its audio ports.
    pub audio: PortValues<AudioSignal>,
    /// The values of its event ports.
    pub events: PortValues<EventSignal>,
}

impl NodeCall {
    /// The ports of signal `K`.
    #[must_use]
    pub fn ports<K: SignalKind>(&self) -> &PortValues<K> {
        K::ports(self)
    }

    /// A call of `node` over `audio` and `events`.
    #[must_use]
    pub const fn new(
        node: NodeKey,
        audio: PortValues<AudioSignal>,
        events: PortValues<EventSignal>,
    ) -> Self {
        Self {
            node,
            audio,
            events,
        }
    }
}

/// The sum of the values that the wires bring into one sink: audio added, events merged in order.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Sum<K: SignalKind> {
    /// The sink the wires end at.
    pub port: K::Sink,
    /// The values added, in the order of their sources.
    pub inputs: Box<[ValueId<K>]>,
    /// The value written.
    pub output: ValueId<K>,
}

/// A read of a delay line, `length` frames back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Delay<K: SignalKind> {
    /// What feeds the line.
    pub line: K::LineSource,
    /// How far back the read is, in frames.
    pub length: Samples,
    /// Which events it delivers: those of the plans its wire was in. Audio has no such choice.
    pub generations: K::Generations,
    /// The value written.
    pub output: ValueId<K>,
}

/// A copy of a value, or of the silence, into a new value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ValueCopy<K: SignalKind> {
    /// What is copied.
    pub input: Input<K>,
    /// The value written.
    pub output: ValueId<K>,
}

/// One operation of a block.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Operation {
    /// A call of a node.
    Call(NodeCall),
    /// A sum of audio wires.
    SumAudio(Sum<AudioSignal>),
    /// A merge of event wires.
    SumEvents(Sum<EventSignal>),
    /// A read of an audio delay line.
    DelayAudio(Delay<AudioSignal>),
    /// A read of an event delay line.
    DelayEvents(Delay<EventSignal>),
    /// A copy of audio.
    CopyAudio(ValueCopy<AudioSignal>),
    /// A copy of events.
    CopyEvents(ValueCopy<EventSignal>),
}

impl Operation {
    /// The operation as a sum of signal `K`, if it is one.
    #[must_use]
    pub fn as_sum<K: SignalKind>(&self) -> Option<&Sum<K>> {
        K::as_sum(self)
    }

    /// The operation as a delay of signal `K`, if it is one.
    #[must_use]
    pub fn as_delay<K: SignalKind>(&self) -> Option<&Delay<K>> {
        K::as_delay(self)
    }

    /// The operation as a copy of signal `K`, if it is one.
    #[must_use]
    pub fn as_copy<K: SignalKind>(&self) -> Option<&ValueCopy<K>> {
        K::as_copy(self)
    }

    /// The values of signal `K` the operation reads, before it writes any. The input of an in-place
    /// port is read.
    pub fn reads<K: SignalKind>(&self) -> impl Iterator<Item = ValueId<K>> + '_ {
        let ports = match self {
            Self::Call(call) => Some(call.ports::<K>()),
            _ => None,
        };
        let inputs = ports.into_iter().flat_map(|ports| {
            let plain = ports.inputs.iter().filter_map(|input| match input {
                Input::Value(value) => Some(*value),
                Input::Silence(_) => None,
            });
            plain.chain(ports.in_place.iter().map(|port| port.input))
        });
        let summed = self
            .as_sum::<K>()
            .into_iter()
            .flat_map(|sum| sum.inputs.iter().copied());
        let copied = self.as_copy::<K>().and_then(|copy| match copy.input {
            Input::Value(value) => Some(value),
            Input::Silence(_) => None,
        });
        inputs.chain(summed).chain(copied)
    }

    /// The values of signal `K` the operation writes. The output of an in-place port is written.
    pub fn writes<K: SignalKind>(&self) -> impl Iterator<Item = ValueId<K>> + '_ {
        let ports = match self {
            Self::Call(call) => Some(call.ports::<K>()),
            _ => None,
        };
        let outputs = ports.into_iter().flat_map(|ports| {
            let plain = ports.outputs.iter().copied();
            plain.chain(ports.in_place.iter().map(|port| port.output))
        });
        let summed = self.as_sum::<K>().map(|sum| sum.output);
        let delayed = self.as_delay::<K>().map(|delay| delay.output);
        let copied = self.as_copy::<K>().map(|copy| copy.output);
        outputs.chain(summed).chain(delayed).chain(copied)
    }
}

/// The value a graph output reads after a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GraphOutput {
    /// The output's key.
    pub node: NodeKey,
    /// What it reads.
    pub value: Input<AudioSignal>,
}

/// The values of a block and what the graph outputs read: the program's data, apart from its
/// operations, which a [`TaskGraph`](crate::TaskGraph) holds.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Program {
    /// The size of every audio value.
    pub audio: ValueSizes<AudioSignal>,
    /// The size of every event value.
    pub events: ValueSizes<EventSignal>,
    /// What each graph output reads, in key order.
    pub outputs: Box<[GraphOutput]>,
}

impl Program {
    /// A program of these values and outputs.
    #[must_use]
    pub fn new(
        audio: ValueSizes<AudioSignal>,
        events: ValueSizes<EventSignal>,
        outputs: impl IntoIterator<Item = GraphOutput>,
    ) -> Self {
        Self {
            audio,
            events,
            outputs: outputs.into_iter().collect(),
        }
    }
}

/// A delay line: what feeds it, its length (the longest read) and the size of what it holds.
///
/// A plan derives its lines from the graph ([`Plan::audio_lines`](crate::Plan::audio_lines)); a draft
/// states none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DelayLine<K: SignalKind> {
    /// What feeds the line.
    pub source: K::LineSource,
    /// The longest read of the line, in frames.
    pub length: Samples,
    /// The size of what the line holds: the size of its source.
    pub size: K::Size,
}

/// The delay lines of one signal, ordered by source.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct DelayLines<K: SignalKind>(Box<[DelayLine<K>]>);

impl<'a, K: SignalKind> IntoIterator for &'a DelayLines<K> {
    type Item = &'a DelayLine<K>;
    type IntoIter = core::slice::Iter<'a, DelayLine<K>>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl<K: SignalKind> DelayLines<K> {
    pub(crate) fn new(lines: impl IntoIterator<Item = DelayLine<K>>) -> Self {
        let mut lines: Vec<DelayLine<K>> = lines.into_iter().collect();
        lines.sort_by_key(|line| line.source);
        Self(lines.into())
    }

    /// The line fed by `source`, or `None`.
    #[must_use]
    pub fn get(&self, source: K::LineSource) -> Option<&DelayLine<K>> {
        let position = self.0.partition_point(|line| line.source < source);
        self.0.get(position).filter(|line| line.source == source)
    }

    /// The lines, ordered by source.
    pub fn iter(
        &self,
    ) -> impl ExactSizeIterator<Item = &DelayLine<K>> + DoubleEndedIterator + core::iter::FusedIterator
    {
        self.0.iter()
    }

    /// The number of lines.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there is no line.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
