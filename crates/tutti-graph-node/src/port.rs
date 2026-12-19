//! The port index types, and the ends of a wire.

use crate::declaration::PortKind;
use core::fmt;

mod sealed {
    /// The private half of [`PortIndex`](super::PortIndex): only this crate makes an index.
    pub trait Sealed {
        /// The index at `position` in a list of ports of its kind, which holds at most
        /// [`MAX_PORTS_PER_KIND`](crate::MAX_PORTS_PER_KIND).
        fn at(position: u8) -> Self;
    }
}

/// A port index: one of [`AudioInput`], [`AudioOutput`], [`AudioInPlace`], [`EventInput`],
/// [`EventOutput`] and [`EventInPlace`].
///
/// An index is the position of a port in the [`Declaration`](crate::Declaration) of the node that
/// holds it, among the ports of its kind, and means nothing else. Its only source is a finished
/// declaration ([`Ports::indices`](crate::Ports::indices) and [`Ports::iter`](crate::Ports::iter)).
/// The trait is sealed: only these six types implement it.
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

    /// The position in the declaration's list of ports of this kind.
    fn position(self) -> usize;
}

/// The index of an audio input port of a node: a position in its declaration. It prints as, for
/// instance, `audio input 0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AudioInput(u8);

/// The index of an audio output port of a node: a position in its declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AudioOutput(u8);

/// The index of an in-place audio port of a node: a position in its declaration.
///
/// The port is one buffer that is both an input and an output: it holds the sum of the wires that
/// end at it when the node is called, and what the node leaves in it is its output. So it is the end
/// of a wire ([`AudioSink::InPlace`]) and the start of one ([`AudioSource::InPlace`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AudioInPlace(u8);

/// The index of an event input port of a node: a position in its declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EventInput(u8);

/// The index of an event output port of a node: a position in its declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EventOutput(u8);

/// The index of an in-place event port of a node: a position in its declaration.
///
/// The port is one list of events that is both an input and an output: it holds the events of the
/// wires that end at it, merged, when the node is called, and what the node leaves in it is its
/// output. So it is the end of a wire ([`EventSink::InPlace`]) and the start of one
/// ([`EventSource::InPlace`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EventInPlace(u8);

/// Implements the sealed constructor, `Display` and [`PortIndex`] of an index type. The six types
/// differ only in their name and kind; each is a type of its own, so each takes its own impls.
macro_rules! port_index {
    ($($index:ident),+ $(,)?) => {$(
        impl sealed::Sealed for $index {
            fn at(position: u8) -> Self {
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

/// The port an audio wire starts at: an audio output, or an in-place audio port.
///
/// A wire never starts at an [`AudioInput`]: no variant names one. Each port index converts into
/// the variant that holds it.
///
/// ```
/// use tutti_buffers::ChannelMap;
/// use tutti_graph_node::{AudioSource, Declaration};
///
/// let declaration = Declaration::builder()
///     .audio_output(ChannelMap::MONO)
///     .audio_in_place(ChannelMap::MONO)
///     .build()?;
/// let [output] = declaration.audio_outputs().indices()?;
/// let [both] = declaration.audio_in_place().indices()?;
/// assert_eq!(AudioSource::from(output), AudioSource::Output(output));
/// assert_eq!(AudioSource::from(both), AudioSource::InPlace(both));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AudioSource {
    /// An audio output port.
    Output(AudioOutput),
    /// An in-place audio port, read after the node's call.
    InPlace(AudioInPlace),
}

/// The port an audio wire ends at: an audio input, or an in-place audio port.
///
/// A wire never ends at an [`AudioOutput`]: no variant names one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AudioSink {
    /// An audio input port.
    Input(AudioInput),
    /// An in-place audio port, filled before the node's call.
    InPlace(AudioInPlace),
}

/// The port an event wire starts at: an event output, or an in-place event port.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EventSource {
    /// An event output port.
    Output(EventOutput),
    /// An in-place event port, read after the node's call.
    InPlace(EventInPlace),
}

/// The port an event wire ends at: an event input, or an in-place event port.
///
/// It is also what a relative rate is relative to ([`RelativeRate::plus`](crate::RelativeRate::plus)):
/// the events that arrive at a sink are the events of its wires.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EventSink {
    /// An event input port.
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

/// The index at `position`, a number below [`MAX_PORTS_PER_KIND`](crate::MAX_PORTS_PER_KIND) because the lists it
/// numbers hold no more.
pub(crate) fn index<P: PortIndex>(position: u8) -> P {
    P::at(position)
}
