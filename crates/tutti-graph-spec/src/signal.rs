//! The two signals a port carries, as types and as a value.

use core::fmt;
use core::hash::Hash;
use tutti_buffers::ChannelCount;
use tutti_graph_node::EventCapacity;

mod sealed {
    /// The private half of [`SignalKind`](super::SignalKind): only this crate names a signal.
    pub trait Sealed {}
}

/// The two signals as data: audio and event.
///
/// [`SignalKind::SIGNAL`] gives the one of a signal type; the errors of the verifier name a signal by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Signal {
    /// Audio values.
    Audio,
    /// Event values.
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

/// The two signals as types: [`AudioSignal`] and [`EventSignal`].
///
/// A signal fixes what the buffer size of a value is. The trait is sealed: only
/// those two types implement it.
///
/// ```compile_fail
/// use tutti_graph_spec::SignalKind;
///
/// #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
/// enum Mine {}
///
/// impl SignalKind for Mine {
///     const SIGNAL: tutti_graph_spec::Signal = tutti_graph_spec::Signal::Audio;
///     type BufferSize = usize;
/// }
/// ```
pub trait SignalKind: sealed::Sealed + Copy + fmt::Debug + Eq + Ord + Hash + 'static {
    /// This signal type as a [`Signal`].
    const SIGNAL: Signal;
    /// The buffer size of a value and of a buffer: a width in channels or a capacity in events.
    type BufferSize: Copy + fmt::Debug + Eq + Ord + Hash;

    /// The buffer size as a number: channels for audio, events for events.
    fn buffer_size_to_usize(size: Self::BufferSize) -> usize;
}

/// The signal type of an audio value: a block of channels. It has no value; it only names the signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AudioSignal {}

/// The signal type of an event value: the events of a block. It has no value; it only names the signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EventSignal {}

impl sealed::Sealed for AudioSignal {}

impl sealed::Sealed for EventSignal {}

impl SignalKind for AudioSignal {
    const SIGNAL: Signal = Signal::Audio;
    type BufferSize = ChannelCount;

    fn buffer_size_to_usize(size: ChannelCount) -> usize {
        size.count()
    }
}

impl SignalKind for EventSignal {
    const SIGNAL: Signal = Signal::Event;
    type BufferSize = EventCapacity;

    fn buffer_size_to_usize(size: EventCapacity) -> usize {
        size.get()
    }
}

/// Defines an index newtype over `u32`, generic over a [`SignalKind`]. A derive cannot do it: it would
/// bound the phantom signal by each trait, which `SignalKind` already implies, so the macro only saves
/// writing the same body twice, once for the value ids and once for the buffer ids.
macro_rules! signal_id {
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

pub(crate) use signal_id;
