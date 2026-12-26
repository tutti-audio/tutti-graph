//! The values of an instance as the audio path finds them: each resolved once, on the control side,
//! to its range of memory and its id in the instance's [`Flags`], which say whether it holds
//! anything this block.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tutti_buffers::ChannelCount;
use tutti_graph_memory::Region;

// The cells below are written once per block by the one operation that writes the value, and read by
// the operations that read it. The task graph orders every reader after the writer: the pool's
// counters release the writer's task and acquire it before the reader's task starts, and two
// operations of one task are in program order. So a cell needs no ordering of its own, and its loads
// and stores are `Relaxed`.

/// The cells of an instance's values, one table each for the audio values' silent flags and the
/// event values' counts, indexed by value id: a value reads and writes its cell through the table
/// its instance owns, so a flag is one load from the table and no value owns an allocation.
#[derive(Debug)]
pub(crate) struct Flags {
    silent: Box<[FlagCell<AtomicBool>]>,
    lens: Box<[FlagCell<AtomicUsize>]>,
}

/// A cell of a table, padded to a quarter of a cache line: a task that reads many values finds them
/// near each other, and few values that different tasks write at once share a line.
#[derive(Debug)]
#[repr(align(16))]
struct FlagCell<T>(T);

impl Flags {
    /// The tables for `audio` audio values, none silent, and `events` event values, none holding an
    /// event.
    pub(crate) fn new(audio: usize, events: usize) -> Self {
        Self {
            silent: (0..audio)
                .map(|_| FlagCell(AtomicBool::new(false)))
                .collect(),
            lens: (0..events).map(|_| FlagCell(AtomicUsize::new(0))).collect(),
        }
    }
}

/// An audio value: its samples, a region of the instance's audio memory that is whole planes of the
/// largest block, its width, and whether it is silent this block.
///
/// A silent value is exact `+0.0`; its memory is not written and no reader looks at it: a reader is
/// given the silence buffer.
#[derive(Clone, Debug)]
pub(crate) struct AudioValue {
    pub(crate) region: Region,
    pub(crate) channels: ChannelCount,
    /// The value's id: its place in the instance's [`Flags`].
    pub(crate) id: u32,
}

impl AudioValue {
    pub(crate) fn is_silent(&self, flags: &Flags) -> bool {
        flags
            .silent
            .get(self.id as usize)
            .is_none_or(|cell| cell.0.load(Ordering::Relaxed))
    }

    pub(crate) fn set_silent(&self, flags: &Flags, silent: bool) {
        if let Some(cell) = flags.silent.get(self.id as usize) {
            cell.0.store(silent, Ordering::Relaxed);
        }
    }
}

/// What an audio input reads: a value, or the silence of a port with no wire, at its width.
#[derive(Clone, Debug)]
pub(crate) enum AudioIn {
    Value(AudioValue),
    Silence(ChannelCount),
}

impl AudioIn {
    /// Whether the input is silent this block.
    pub(crate) fn is_silent(&self, flags: &Flags) -> bool {
        match self {
            Self::Value(value) => value.is_silent(flags),
            Self::Silence(_) => true,
        }
    }
}

/// An event value: its slots, a region of the instance's event memory as long as its rate, and the
/// number of events stored in them this block. A value with no event is silent.
#[derive(Clone, Debug)]
pub(crate) struct EventValue {
    pub(crate) slots: Region,
    /// The value's id: its place in the instance's [`Flags`].
    pub(crate) id: u32,
}

impl EventValue {
    pub(crate) fn len(&self, flags: &Flags) -> usize {
        flags
            .lens
            .get(self.id as usize)
            .map_or(0, |cell| cell.0.load(Ordering::Relaxed))
    }

    pub(crate) fn set_len(&self, flags: &Flags, len: usize) {
        if let Some(cell) = flags.lens.get(self.id as usize) {
            cell.0.store(len, Ordering::Relaxed);
        }
    }

    /// The number of slots that hold this block's events.
    pub(crate) fn filled(&self, flags: &Flags) -> usize {
        self.len(flags).min(self.slots.len())
    }
}

/// What an event input reads: a value, or no event.
#[derive(Clone, Debug)]
pub(crate) enum EventIn {
    Value(EventValue),
    Silence,
}

impl EventIn {
    /// The number of events the input holds this block.
    pub(crate) fn len(&self, flags: &Flags) -> usize {
        match self {
            Self::Value(value) => value.len(flags),
            Self::Silence => 0,
        }
    }

    pub(crate) fn is_silent(&self, flags: &Flags) -> bool {
        self.len(flags) == 0
    }
}
