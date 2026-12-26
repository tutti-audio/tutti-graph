//! A [`Program`]: what one block does, as operations on values, with no memory chosen yet.
//!
//! A *value* is what one operation writes in a block: an audio buffer, or a list of events. It has
//! one writer and any number of readers. An [`Operation`] is one of:
//!
//! - a [`NodeCall`], which runs one node over the values of its ports;
//! - a [`Sum`], which adds audio values, or merges event values, that wires bring into one port;
//! - a [`Delay`], which reads a delay line some frames back;
//! - a [`ValueCopy`], which copies a value or silence, for an in-place port whose input is read
//!   elsewhere too or has no wire.

use crate::signal::{AudioSignal, EventSignal, SignalKind};
use crate::wire::NodeKey;
use core::fmt;
use core::marker::PhantomData;
use tutti_units::Samples;

/// The number of a value among the values of signal `K`.
///
/// `K` is [`AudioSignal`] or [`EventSignal`], so an audio id cannot be used for an event.
pub struct ValueId<K>(u32, PhantomData<fn() -> K>);

impl<K> ValueId<K> {
    /// Creates the id of value number `index`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_spec::{AudioSignal, ValueId};
    ///
    /// let id = ValueId::<AudioSignal>::new(3);
    /// assert_eq!((id.get(), id.to_string()), (3, "value 3".into()));
    /// assert_eq!(ValueId::<AudioSignal>::from_position(3), id);
    /// ```
    #[must_use]
    pub const fn new(index: u32) -> Self {
        Self(index, PhantomData)
    }

    /// Creates the id of the value at `position` in its list.
    ///
    /// A position past `u32::MAX` gives the last id. See [`ValueId::new`] for an example.
    #[must_use]
    pub fn from_position(position: usize) -> Self {
        Self::new(u32::try_from(position).unwrap_or(u32::MAX))
    }

    /// Returns the value's number.
    ///
    /// See [`ValueId::new`] for an example.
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

/// The size of every value of one signal, in value order.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct ValueSizes<K: SignalKind>(Box<[K::Size]>);

impl<K: SignalKind> ValueSizes<K> {
    /// Creates the list. The first size is value 0's. See [`Plan::verify`](crate::Plan::verify) for
    /// an example.
    #[must_use]
    pub fn new(sizes: impl IntoIterator<Item = K::Size>) -> Self {
        Self(sizes.into_iter().collect())
    }

    /// Returns the size of `value`, or `None` past the last one.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelCount;
    /// use tutti_graph_spec::{AudioSignal, ValueId, ValueSizes};
    ///
    /// let sizes = ValueSizes::<AudioSignal>::new([ChannelCount::MONO, ChannelCount::STEREO]);
    /// assert_eq!(sizes.get(ValueId::new(1)), Some(ChannelCount::STEREO));
    /// assert_eq!(sizes.get(ValueId::new(2)), None);
    /// ```
    #[must_use]
    pub fn get(&self, value: ValueId<K>) -> Option<K::Size> {
        self.0.get(value.get() as usize).copied()
    }

    /// Returns the number of values.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns whether there is no value.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns the sizes in value order.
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
    /// A value that an earlier operation wrote.
    Value(ValueId<K>),
    /// Silence: zeros for audio, no events for events.
    Silence(K::Silence),
}

/// The values of an in-place port: the one it holds before the call and the one after.
///
/// The two are one buffer, so the storage puts them at one offset. The input is used up: nothing
/// reads it after the call. A port with no wire, or with an input read elsewhere too, gets its
/// input from a [`ValueCopy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InPlace<K: SignalKind> {
    /// The value the port holds when the node is called.
    pub input: ValueId<K>,
    /// The value the port holds after the call.
    pub output: ValueId<K>,
}

/// The values of a node call's ports of one signal, in the order of the node's declaration.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct PortValues<K: SignalKind> {
    /// What each input port reads.
    pub inputs: Box<[Input<K>]>,
    /// What each output port writes.
    pub outputs: Box<[ValueId<K>]>,
    /// What each in-place port holds before and after the call.
    pub in_place: Box<[InPlace<K>]>,
}

impl<K: SignalKind> PortValues<K> {
    /// Creates the lists, each in declaration order. See [`Plan::verify`](crate::Plan::verify) for
    /// an example.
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
    /// Returns the values of the ports of signal `K`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_spec::{AudioSignal, NodeCall, NodeKey, PortValues, ValueId};
    ///
    /// let audio = PortValues::new([], [ValueId::new(0)], []);
    /// let call = NodeCall::new(NodeKey::new(1), audio, PortValues::new([], [], []));
    /// assert_eq!(*call.ports::<AudioSignal>().outputs, [ValueId::new(0)]);
    /// ```
    #[must_use]
    pub fn ports<K: SignalKind>(&self) -> &PortValues<K> {
        K::ports(self)
    }

    /// Creates a call of `node`. See [`ports`](Self::ports) for an example.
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

/// The sum of the values that wires bring into one port: audio added, events merged in order.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Sum<K: SignalKind> {
    /// The port the wires end at.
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

/// A copy of a value, or of silence, into a new value.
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
    /// Returns the operation as a sum of signal `K`, if it is one.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_spec::{AudioSignal, EventSignal, Input, Operation, ValueCopy, ValueId};
    /// use tutti_buffers::ChannelCount;
    ///
    /// let silence = Input::Silence(ChannelCount::MONO);
    /// let copy = Operation::CopyAudio(ValueCopy { input: silence, output: ValueId::new(0) });
    /// assert!(copy.as_copy::<AudioSignal>().is_some());
    /// assert!(copy.as_copy::<EventSignal>().is_none());
    /// assert!(copy.as_sum::<AudioSignal>().is_none());
    /// assert!(copy.as_delay::<AudioSignal>().is_none());
    /// // It reads nothing (silence is not a value) and writes value 0.
    /// assert_eq!(copy.reads::<AudioSignal>().count(), 0);
    /// assert_eq!(copy.writes::<AudioSignal>().collect::<Vec<_>>(), [ValueId::new(0)]);
    /// ```
    #[must_use]
    pub fn as_sum<K: SignalKind>(&self) -> Option<&Sum<K>> {
        K::as_sum(self)
    }

    /// Returns the operation as a delay of signal `K`, if it is one.
    ///
    /// See [`as_sum`](Self::as_sum) for an example.
    #[must_use]
    pub fn as_delay<K: SignalKind>(&self) -> Option<&Delay<K>> {
        K::as_delay(self)
    }

    /// Returns the operation as a copy of signal `K`, if it is one.
    ///
    /// See [`as_sum`](Self::as_sum) for an example.
    #[must_use]
    pub fn as_copy<K: SignalKind>(&self) -> Option<&ValueCopy<K>> {
        K::as_copy(self)
    }

    /// Returns the values of signal `K` the operation reads, including the input of an in-place
    /// port.
    ///
    /// See [`as_sum`](Self::as_sum) for an example.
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

    /// Returns the values of signal `K` the operation writes, including the output of an in-place
    /// port.
    ///
    /// See [`as_sum`](Self::as_sum) for an example.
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

/// What one graph output reads after a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GraphOutput {
    /// The output's key.
    pub node: NodeKey,
    /// What it reads.
    pub value: Input<AudioSignal>,
}

/// The values of a block and what the outputs read. The operations are in a
/// [`TaskGraph`](crate::TaskGraph).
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
    /// Creates a program from its values and outputs. See [`Plan::verify`](crate::Plan::verify) for
    /// an example.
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

/// A delay line: what feeds it, its length and the size of what it holds.
///
/// A delay line keeps the recent past of a signal, so that it can be read back later. A plan works
/// them out from the graph ([`Plan::audio_lines`](crate::Plan::audio_lines)). A draft states none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DelayLine<K: SignalKind> {
    /// What feeds the line.
    pub source: K::LineSource,
    /// The longest read of the line, in frames.
    pub length: Samples,
    /// The size of what the line holds, which is that of its source.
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

    /// Returns the line fed by `source`, or `None`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_spec::{AudioLineSource, AudioSignal, DelayLines};
    /// use tutti_units::Samples;
    ///
    /// /// How far back anything reads from `source`.
    /// fn reach(lines: &DelayLines<AudioSignal>, source: AudioLineSource) -> Option<Samples> {
    ///     lines.get(source).map(|line| line.length)
    /// }
    /// ```
    #[must_use]
    pub fn get(&self, source: K::LineSource) -> Option<&DelayLine<K>> {
        let position = self.0.partition_point(|line| line.source < source);
        self.0.get(position).filter(|line| line.source == source)
    }

    /// Returns the lines, ordered by source.
    pub fn iter(
        &self,
    ) -> impl ExactSizeIterator<Item = &DelayLine<K>> + DoubleEndedIterator + core::iter::FusedIterator
    {
        self.0.iter()
    }

    /// Returns the number of lines.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns whether there is no line.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}
