//! The two signals of a graph, audio and events, and what differs between them in a program.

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

/// A signal: audio or events.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Signal {
    /// Audio: planes of samples.
    Audio,
    /// Events: lists of timed messages.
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

/// What a program states differently for the two signals: [`AudioSignal`] and [`EventSignal`].
///
/// The ids, operations and storage of a program are generic over a `SignalKind`, so an audio value
/// cannot be named where an event value is meant. The trait is sealed.
pub trait SignalKind: sealed::Sealed + Copy + fmt::Debug + Eq + Ord + Hash + 'static {
    /// Which signal this is.
    const SIGNAL: Signal;

    /// The size of a value: its channels for audio (each a plane of the largest block), its rate for
    /// events (each a slot).
    type Size: Copy + fmt::Debug + Eq + Ord + Hash;

    /// What feeds a delay line.
    type LineSource: Copy + fmt::Debug + Eq + Ord + Hash + fmt::Display;

    /// What the silence a port with no wire reads states: its channels for audio, nothing for events.
    type Silence: Copy + fmt::Debug + Eq + Ord + Hash;

    /// Which events a delay delivers: the plans whose events it reads for events ([`GenerationRange`]), nothing
    /// for audio, whose lines keep no generation.
    type Generations: Copy + fmt::Debug + Eq + Ord + Hash;

    /// The port a sum of wires fills.
    type Sink: Copy + fmt::Debug + Eq + Ord + Hash + fmt::Display;

    /// The number of units of storage a value of `size` takes: planes for audio, slots for events.
    fn units(size: Self::Size) -> u64;

    /// The units the silence a port reads takes.
    fn silence_units(silence: Self::Silence) -> u64;

    /// The ports of this signal of `call`.
    fn ports(call: &NodeCall) -> &PortValues<Self>;

    /// `operation` as a sum of this signal, if it is one.
    fn as_sum(operation: &Operation) -> Option<&Sum<Self>>;

    /// `operation` as a delay of this signal, if it is one.
    fn as_delay(operation: &Operation) -> Option<&Delay<Self>>;

    /// `operation` as a copy of this signal, if it is one.
    fn as_copy(operation: &Operation) -> Option<&ValueCopy<Self>>;
}

/// What feeds an audio delay line: an audio source port, or the sum of the wires into a graph output.
///
/// A source's line holds what the source writes, and every delay the source's wires need reads it. A
/// graph output with several wires has a line of its own, fed by their sum, so one delay lines up the
/// output; an output with one wire reads that wire's source's line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AudioLineSource {
    /// The audio source port.
    Source(Port<AudioSource>),
    /// The sum of the wires into the graph output with this key.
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

/// The audio signal. It has no value: it names a signal in the types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AudioSignal {}

/// The event signal. It has no value: it names a signal in the types.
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
