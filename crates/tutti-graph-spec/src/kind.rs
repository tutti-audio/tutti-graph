//! The two kinds of value, as types and as run-time names.

use crate::program::AudioDelayKey;
use crate::wire::EventWire;
use core::fmt;
use core::hash::Hash;
use tutti_buffers::ChannelCount;
use tutti_graph_node::{
    AudioInput, AudioOutput, EventCapacity, EventInput, EventOutput, PortIndex,
};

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

    /// The size as a number: channels for audio, events for events (none for the idle buffer).
    fn count(size: Self::Size) -> usize;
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

    fn count(size: ChannelCount) -> usize {
        size.count()
    }
}

impl Kind for Event {
    const KIND: ValueKind = ValueKind::Event;
    type Size = Option<EventCapacity>;
    type DelayKey = EventWire;
    type Out = EventOutput;
    type In = EventInput;

    fn count(size: Option<EventCapacity>) -> usize {
        size.map_or(0, EventCapacity::get)
    }
}

/// Defines an index newtype over `u32`, generic over a [`Kind`]. A derive cannot do it: it would
/// bound the phantom kind by each trait, which `Kind` already implies, so the macro only saves
/// writing the same body three times.
macro_rules! kind_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name<K>(u32, ::core::marker::PhantomData<fn() -> K>);

        impl<K> $name<K> {
            /// The id numbered `index`.
            #[must_use]
            pub const fn new(index: u32) -> Self {
                Self(index, ::core::marker::PhantomData)
            }

            /// The number.
            #[must_use]
            pub const fn get(self) -> u32 {
                self.0
            }
        }
    };
}

pub(crate) use kind_id;
