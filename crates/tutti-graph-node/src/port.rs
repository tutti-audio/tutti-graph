//! The port index types.

use core::fmt;

mod sealed {
    /// The private half of [`PortIndex`](super::PortIndex): only this crate makes an index.
    pub trait Sealed {
        /// The index at `position` in a list of ports of its kind, which holds at most
        /// [`MAX_PORTS`](crate::MAX_PORTS).
        fn at(position: u8) -> Self;
    }
}

/// A port index: one of [`AudioInput`], [`AudioOutput`], [`EventInput`] and [`EventOutput`].
///
/// An index is the position of a port in the [`Declaration`](crate::Declaration) of the node that
/// holds it, and means nothing else. Its only source is a finished declaration
/// ([`Ports::indices`](crate::Ports::indices) and [`Ports::iter`](crate::Ports::iter)). The trait is
/// sealed: only these four types implement it.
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
pub trait PortIndex: sealed::Sealed + Copy + fmt::Debug + Eq + core::hash::Hash + Ord {
    /// The position in the declaration's list of ports of this kind.
    fn position(self) -> usize;
}

/// The index of an audio input port of a node: a position in its declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AudioInput(u8);

/// The index of an audio output port of a node: a position in its declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AudioOutput(u8);

/// The index of an event input port of a node: a position in its declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EventInput(u8);

/// The index of an event output port of a node: a position in its declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EventOutput(u8);

impl sealed::Sealed for AudioInput {
    fn at(position: u8) -> Self {
        Self(position)
    }
}

impl PortIndex for AudioInput {
    fn position(self) -> usize {
        usize::from(self.0)
    }
}

impl sealed::Sealed for AudioOutput {
    fn at(position: u8) -> Self {
        Self(position)
    }
}

impl PortIndex for AudioOutput {
    fn position(self) -> usize {
        usize::from(self.0)
    }
}

impl sealed::Sealed for EventInput {
    fn at(position: u8) -> Self {
        Self(position)
    }
}

impl PortIndex for EventInput {
    fn position(self) -> usize {
        usize::from(self.0)
    }
}

impl sealed::Sealed for EventOutput {
    fn at(position: u8) -> Self {
        Self(position)
    }
}

impl PortIndex for EventOutput {
    fn position(self) -> usize {
        usize::from(self.0)
    }
}

/// The index at `position`, a number below [`MAX_PORTS`](crate::MAX_PORTS) because the lists it
/// numbers hold no more.
pub(crate) fn index<P: PortIndex>(position: u8) -> P {
    P::at(position)
}
