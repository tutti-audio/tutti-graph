//! The port index types.

use core::fmt;

/// A position in the list of ports of one kind in a [`Declaration`](crate::Declaration), as the
/// token a [`PortIndex`] is made from.
///
/// Only this crate makes one, so only this crate makes a port index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position(u8);

impl Position {
    /// The position `index`, which the caller keeps below [`MAX_PORTS`](crate::MAX_PORTS).
    pub(crate) const fn new(index: u8) -> Self {
        Self(index)
    }
}

/// A port index: one of [`AudioInput`], [`AudioOutput`], [`EventInput`] and [`EventOutput`].
///
/// An index is the position of a port in the [`Declaration`](crate::Declaration) of the node that
/// holds it, and means nothing else. Its only source is a finished declaration
/// ([`Ports::indices`](crate::Ports::indices) and [`Ports::iter`](crate::Ports::iter)), because
/// [`from_position`](Self::from_position) takes a [`Position`], which only this crate makes.
pub trait PortIndex: Copy + fmt::Debug + Eq + core::hash::Hash + Ord {
    /// The port at `position`.
    fn from_position(position: Position) -> Self;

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

impl PortIndex for AudioInput {
    fn from_position(position: Position) -> Self {
        Self(position.0)
    }
    fn position(self) -> usize {
        usize::from(self.0)
    }
}

impl PortIndex for AudioOutput {
    fn from_position(position: Position) -> Self {
        Self(position.0)
    }
    fn position(self) -> usize {
        usize::from(self.0)
    }
}

impl PortIndex for EventInput {
    fn from_position(position: Position) -> Self {
        Self(position.0)
    }
    fn position(self) -> usize {
        usize::from(self.0)
    }
}

impl PortIndex for EventOutput {
    fn from_position(position: Position) -> Self {
        Self(position.0)
    }
    fn position(self) -> usize {
        usize::from(self.0)
    }
}

/// The index at `position`, which is below [`MAX_PORTS`](crate::MAX_PORTS) because a list holds no more.
pub(crate) fn index<P: PortIndex>(position: usize) -> P {
    let position = u8::try_from(position).unwrap_or(u8::MAX);
    P::from_position(Position::new(position))
}
