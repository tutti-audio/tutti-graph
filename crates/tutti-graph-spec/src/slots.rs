//! The slots: which buffer holds each value.

use crate::kind::{Audio, Event, Kind};
use crate::program::{BufferId, ValueId};

/// The buffers of one kind and the buffer of each value.
///
/// A buffer is one buffer of the instance, of one size. Buffer 0 is the idle buffer: it is never written, an
/// audio idle buffer holds silence and the event idle buffer is empty, and an input port with no wire
/// reads it. The audio idle buffer is as wide as the widest input port that reads it.
///
/// The struct is `#[non_exhaustive]`: it is made with [`new`](Self::new).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Arena<K: Kind> {
    /// The buffer of each value, by [`ValueId`]. A value's buffer has exactly the value's size.
    pub of_value: Box<[BufferId<K>]>,
    /// The size of each buffer, by [`BufferId`]. The first is the idle buffer's.
    pub sizes: Box<[K::Size]>,
}

impl<K: Kind> Arena<K> {
    /// An arena of the buffers of sizes `sizes`, the first the idle buffer's, in which value `i` lives in
    /// the buffer `of_value[i]`.
    #[must_use]
    pub fn new(
        of_value: impl IntoIterator<Item = BufferId<K>>,
        sizes: impl IntoIterator<Item = K::Size>,
    ) -> Self {
        Self {
            of_value: of_value.into_iter().collect(),
            sizes: sizes.into_iter().collect(),
        }
    }

    /// The idle buffer: the first buffer.
    #[must_use]
    pub const fn idle() -> BufferId<K> {
        BufferId::new(0)
    }

    /// The buffer of `value`, or `None` past the last value.
    #[must_use]
    pub fn buffer_of(&self, value: ValueId<K>) -> Option<BufferId<K>> {
        self.of_value.get(value.get() as usize).copied()
    }

    /// The size of `buffer`, or `None` past the last buffer.
    #[must_use]
    pub fn size_of(&self, buffer: BufferId<K>) -> Option<K::Size> {
        self.sizes.get(buffer.get() as usize).copied()
    }
}

/// The audio and event arenas of a plan.
///
/// The struct is `#[non_exhaustive]`: it is made with [`new`](Self::new).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Slots {
    /// The audio buffers.
    pub audio: Arena<Audio>,
    /// The event buffers.
    pub events: Arena<Event>,
}

impl Slots {
    /// The slots of the `audio` and `events` arenas.
    #[must_use]
    pub const fn new(audio: Arena<Audio>, events: Arena<Event>) -> Self {
        Self { audio, events }
    }
}
