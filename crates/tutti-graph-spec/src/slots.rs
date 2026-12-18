//! The slots: which run holds each value.

use crate::program::{Audio, Event, Kind, RunId, ValueId};

/// The runs of one kind and the run of each value.
///
/// A run is one buffer of the instance, of one size. Run 0 is the idle run: it is never written, an
/// audio idle run holds silence and the event idle run is empty, and an input port with no wire
/// reads it. The audio idle run is as wide as the widest input port that reads it.
///
/// The struct is `#[non_exhaustive]`: it is made with [`new`](Self::new).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Arena<K: Kind> {
    /// The run of each value, by [`ValueId`]. A value's run has exactly the value's size.
    pub of_value: Box<[RunId<K>]>,
    /// The size of each run, by [`RunId`]. The first is the idle run's.
    pub sizes: Box<[K::Size]>,
}

impl<K: Kind> Arena<K> {
    /// An arena of the runs of sizes `sizes`, the first the idle run's, in which value `i` lives in
    /// the run `of_value[i]`.
    #[must_use]
    pub fn new(
        of_value: impl IntoIterator<Item = RunId<K>>,
        sizes: impl IntoIterator<Item = K::Size>,
    ) -> Self {
        Self {
            of_value: of_value.into_iter().collect(),
            sizes: sizes.into_iter().collect(),
        }
    }

    /// The idle run: the first run.
    #[must_use]
    pub const fn idle() -> RunId<K> {
        RunId::new(0)
    }

    /// The run of `value`, or `None` past the last value.
    #[must_use]
    pub fn run_of(&self, value: ValueId<K>) -> Option<RunId<K>> {
        self.of_value.get(value.get() as usize).copied()
    }

    /// The size of `run`, or `None` past the last run.
    #[must_use]
    pub fn size_of(&self, run: RunId<K>) -> Option<K::Size> {
        self.sizes.get(run.get() as usize).copied()
    }
}

/// The audio and event arenas of a plan.
///
/// The struct is `#[non_exhaustive]`: it is made with [`new`](Self::new).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Slots {
    /// The audio runs.
    pub audio: Arena<Audio>,
    /// The event runs.
    pub events: Arena<Event>,
}

impl Slots {
    /// The slots of the `audio` and `events` arenas.
    #[must_use]
    pub const fn new(audio: Arena<Audio>, events: Arena<Event>) -> Self {
        Self { audio, events }
    }
}
