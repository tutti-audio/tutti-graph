//! Port indices, and the two ends of a wire.

use crate::declaration::PortKind;
use core::fmt;

mod sealed {
    /// The private half of [`PortIndex`](super::PortIndex): only this crate makes an index.
    pub trait Sealed {
        /// The index at `position` in a list of ports of its kind, which holds at most
        /// [`MAX_PORTS_PER_KIND`](crate::MAX_PORTS_PER_KIND).
        fn from_position(position: u8) -> Self;
    }
}

/// The number of a port: how a processor says which of its ports it means.
///
/// There is one type per kind of port: [`AudioInput`], [`AudioOutput`], [`AudioInPlace`],
/// [`EventInput`], [`EventOutput`] and [`EventInPlace`]. So an input cannot be used where an output
/// is meant.
///
/// An index is the port's position in the node's own [`Declaration`](crate::Declaration), among
/// ports of that kind. You get one when you add the port, or from
/// [`Ports::indices`](crate::Ports::indices).
///
/// The trait is sealed, so only these six types implement it:
///
/// ```compile_fail
/// use tutti_graph_node::PortIndex;
///
/// #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
/// struct Mine;
///
/// impl PortIndex for Mine {
///     fn position(self) -> usize {
///         0
///     }
/// }
/// ```
pub trait PortIndex:
    sealed::Sealed + Copy + fmt::Debug + fmt::Display + Eq + core::hash::Hash + Ord
{
    /// The kind of port the index names.
    const PORT_KIND: PortKind;

    /// Returns the position among the node's ports of this kind, from 0.
    fn position(self) -> usize;
}

/// The index of an audio input. It prints as `audio input 0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AudioInput(u8);

/// The index of an audio output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AudioOutput(u8);

/// The index of an in-place audio port: one buffer that is both input and output.
///
/// When the node is called it holds the sum of the wires into it, and what the node leaves in it
/// is the output. So a wire can end at it ([`AudioSink::InPlace`]) and start at it
/// ([`AudioSource::InPlace`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AudioInPlace(u8);

/// The index of an event input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EventInput(u8);

/// The index of an event output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EventOutput(u8);

/// The index of an in-place event port: one list of events that is both input and output.
///
/// When the node is called it holds the merged events of the wires into it, and what the node
/// leaves in it is the output. So a wire can end at it ([`EventSink::InPlace`]) and start at it
/// ([`EventSource::InPlace`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EventInPlace(u8);

/// Implements the sealed constructor, `Display` and [`PortIndex`] of an index type. The six types
/// differ only in their name and kind; each is a type of its own, so each takes its own impls.
macro_rules! port_index {
    ($($index:ident),+ $(,)?) => {$(
        impl sealed::Sealed for $index {
            fn from_position(position: u8) -> Self {
                Self(position)
            }
        }

        impl fmt::Display for $index {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{} {}", Self::PORT_KIND, self.0)
            }
        }

        impl PortIndex for $index {
            const PORT_KIND: PortKind = PortKind::$index;

            fn position(self) -> usize {
                usize::from(self.0)
            }
        }
    )+};
}

port_index!(
    AudioInput,
    AudioOutput,
    AudioInPlace,
    EventInput,
    EventOutput,
    EventInPlace
);

/// Where an audio wire starts: an audio output or an in-place audio port.
///
/// No variant names an input, so a wire cannot start at one. A port index converts into the
/// variant that holds it:
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{AudioSource, Declaration};
///
/// let mut declaration = Declaration::new();
/// let output = declaration.audio_output(ChannelMap::MONO);
/// let both = declaration.audio_in_place(ChannelMap::MONO);
/// assert_eq!(AudioSource::from(output), AudioSource::Output(output));
/// assert_eq!(AudioSource::from(both), AudioSource::InPlace(both));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AudioSource {
    /// An audio output.
    Output(AudioOutput),
    /// An in-place audio port, read after the node's call.
    InPlace(AudioInPlace),
}

/// Where an audio wire ends: an audio input or an in-place audio port.
///
/// No variant names an output, so a wire cannot end at one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AudioSink {
    /// An audio input.
    Input(AudioInput),
    /// An in-place audio port, filled before the node's call.
    InPlace(AudioInPlace),
}

/// Where an event wire starts: an event output or an in-place event port.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EventSource {
    /// An event output.
    Output(EventOutput),
    /// An in-place event port, read after the node's call.
    InPlace(EventInPlace),
}

/// Where an event wire ends: an event input or an in-place event port.
///
/// A [`RelativeRate`](crate::RelativeRate) also follows one, with
/// [`with_term`](crate::RelativeRate::with_term).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EventSink {
    /// An event input.
    Input(EventInput),
    /// An in-place event port, filled before the node's call.
    InPlace(EventInPlace),
}

/// Implements `From` of each port index into the wire end that holds it, and `Display` of the end
/// as the port it names.
macro_rules! wire_end {
    ($end:ident { $($variant:ident($index:ident)),+ }) => {
        $(
            impl From<$index> for $end {
                fn from(port: $index) -> Self {
                    Self::$variant(port)
                }
            }
        )+

        impl fmt::Display for $end {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match self {
                    $(Self::$variant(port) => port.fmt(f),)+
                }
            }
        }
    };
}

wire_end!(AudioSource { Output(AudioOutput), InPlace(AudioInPlace) });
wire_end!(AudioSink { Input(AudioInput), InPlace(AudioInPlace) });
wire_end!(EventSource { Output(EventOutput), InPlace(EventInPlace) });
wire_end!(EventSink { Input(EventInput), InPlace(EventInPlace) });

/// The index at `position`, a number below [`MAX_PORTS_PER_KIND`](crate::MAX_PORTS_PER_KIND)
/// because the lists it numbers hold no more.
pub(crate) fn index<P: PortIndex>(position: u8) -> P {
    P::from_position(position)
}
