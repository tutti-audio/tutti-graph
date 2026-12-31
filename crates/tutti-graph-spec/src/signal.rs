//! The two kinds of signal, audio and events, and what differs between them.

use crate::lifetime::GenerationRange;
use crate::program::{Delay, InPlace, NodeCall, Operation, PortValues, Sum, ValueCopy};
use crate::wire::{NodeKey, Port};
use core::fmt;
use core::hash::Hash;
use tutti_buffers::ChannelCount;
use tutti_graph_node::{AudioSink, AudioSource, EventSink, EventSource, Rate};

mod sealed {
    /// Only this crate's two signal types are signals.
    pub trait Sealed {}
}

/// The kind of a signal: audio or events.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Signal {
    /// Audio: planes of samples, one per channel.
    Audio,
    /// Events: lists of messages, each at a frame.
    Event,
}

impl fmt::Display for Signal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Audio => "audio",
            Self::Event => "event",
        })
    }
}

/// What a program states differently for audio and for events: [`AudioSignal`] and
/// [`EventSignal`].
///
/// The ids, operations and storage of a program are generic over it, so an audio value cannot be
/// used where an event value is meant. The trait is sealed.
pub trait SignalKind: sealed::Sealed + Copy + fmt::Debug + Eq + Ord + Hash + 'static {
    /// Which signal this is.
    const SIGNAL: Signal;

    /// The size of a value: its channels for audio, its rate for events.
    ///
    /// An audio value has one plane of the largest block per channel. An event value has one slot
    /// per event its rate allows.
    type Size: Copy + fmt::Debug + Eq + Ord + Hash;

    /// What feeds a delay line.
    type LineSource: Copy + fmt::Debug + Eq + Ord + Hash + fmt::Display;

    /// What the silence read by a port with no wire states: its channels for audio, nothing for
    /// events.
    type Silence: Copy + fmt::Debug + Eq + Ord + Hash;

    /// Which events a delay delivers.
    ///
    /// For events it is the plans whose events are read ([`GenerationRange`]). Audio has nothing
    /// here, since its delay lines keep no plan number.
    type Generations: Copy + fmt::Debug + Eq + Ord + Hash;

    /// The port a sum of wires fills.
    type Sink: Copy + fmt::Debug + Eq + Ord + Hash + fmt::Display;

    /// Returns how many units of storage a value of `size` takes: planes for audio, slots for
    /// events.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelCount;
    /// use tutti_graph_node::Rate;
    /// use tutti_graph_spec::{AudioSignal, EventSignal, SignalKind};
    ///
    /// assert_eq!(AudioSignal::units(ChannelCount::STEREO), 2);
    /// assert_eq!(EventSignal::units(Rate::new(16)), 16);
    /// ```
    fn units(size: Self::Size) -> u64;

    /// Returns the units the silence read by a port takes.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::ChannelCount;
    /// use tutti_graph_spec::{AudioSignal, EventSignal, SignalKind};
    ///
    /// assert_eq!(AudioSignal::silence_units(ChannelCount::STEREO), 2);
    /// assert_eq!(EventSignal::silence_units(()), 0);
    /// ```
    fn silence_units(silence: Self::Silence) -> u64;

    /// Returns the values of `call`'s ports of this signal.
    ///
    /// See [`NodeCall::ports`](crate::NodeCall::ports), which calls it.
    fn ports(call: &NodeCall) -> &PortValues<Self>;

    /// Returns `operation` as a sum of this signal, if it is one.
    ///
    /// See [`Operation::as_sum`], which calls it.
    fn as_sum(operation: &Operation) -> Option<&Sum<Self>>;

    /// Returns `operation` as a delay of this signal, if it is one.
    ///
    /// See [`Operation::as_delay`], which calls it.
    fn as_delay(operation: &Operation) -> Option<&Delay<Self>>;

    /// Returns `operation` as a copy of this signal, if it is one.
    ///
    /// See [`Operation::as_copy`], which calls it.
    fn as_copy(operation: &Operation) -> Option<&ValueCopy<Self>>;
}

/// What feeds an audio delay line: a source port, or the sum of the wires into a graph output.
///
/// A source's line holds what the source writes, and every delay on its wires reads it. An output
/// that is delayed has a line of its own, fed by the sum of its wires, even of one, so one delay
/// lines it up and the line goes on holding what the output was given when wires come and go.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AudioLineSource {
    /// The audio source port.
    Source(Port<AudioSource>),
    /// The sum of the wires into the output with this key.
    Output(NodeKey),
}

impl fmt::Display for AudioLineSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(port) => write!(f, "the line of {port}"),
            Self::Output(output) => write!(f, "the line of output {output}"),
        }
    }
}

/// Names audio in types. It has no value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AudioSignal {}

/// Names events in types. It has no value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EventSignal {}

impl sealed::Sealed for AudioSignal {}

impl sealed::Sealed for EventSignal {}

impl SignalKind for AudioSignal {
    const SIGNAL: Signal = Signal::Audio;
    type Size = ChannelCount;
    type LineSource = AudioLineSource;
    type Silence = ChannelCount;
    type Generations = ();
    type Sink = Port<AudioSink>;

    fn units(size: ChannelCount) -> u64 {
        size.count() as u64
    }

    fn silence_units(silence: ChannelCount) -> u64 {
        silence.count() as u64
    }

    fn ports(call: &NodeCall) -> &PortValues<Self> {
        &call.audio
    }

    fn as_sum(operation: &Operation) -> Option<&Sum<Self>> {
        match operation {
            Operation::SumAudio(sum) => Some(sum),
            _ => None,
        }
    }

    fn as_delay(operation: &Operation) -> Option<&Delay<Self>> {
        match operation {
            Operation::DelayAudio(delay) => Some(delay),
            _ => None,
        }
    }

    fn as_copy(operation: &Operation) -> Option<&ValueCopy<Self>> {
        match operation {
            Operation::CopyAudio(copy) => Some(copy),
            _ => None,
        }
    }
}

impl SignalKind for EventSignal {
    const SIGNAL: Signal = Signal::Event;
    type Size = Rate;
    type LineSource = Port<EventSource>;
    type Silence = ();
    type Generations = GenerationRange;
    type Sink = Port<EventSink>;

    fn units(size: Rate) -> u64 {
        size.get()
    }

    fn silence_units((): ()) -> u64 {
        0
    }

    fn ports(call: &NodeCall) -> &PortValues<Self> {
        &call.events
    }

    fn as_sum(operation: &Operation) -> Option<&Sum<Self>> {
        match operation {
            Operation::SumEvents(sum) => Some(sum),
            _ => None,
        }
    }

    fn as_delay(operation: &Operation) -> Option<&Delay<Self>> {
        match operation {
            Operation::DelayEvents(delay) => Some(delay),
            _ => None,
        }
    }

    fn as_copy(operation: &Operation) -> Option<&ValueCopy<Self>> {
        match operation {
            Operation::CopyEvents(copy) => Some(copy),
            _ => None,
        }
    }
}

/// The in-place ports of `call` of signal `K`: each with the value it holds on entry and after.
pub(crate) fn in_place<K: SignalKind>(call: &NodeCall) -> &[InPlace<K>] {
    &call.ports::<K>().in_place
}
