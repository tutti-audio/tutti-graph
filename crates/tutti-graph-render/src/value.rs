//! The values of an instance as the audio path finds them: each resolved once, on the control side,
//! to its range of memory and the cell that says whether it holds anything this block.

use core::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tutti_buffers::ChannelCount;

// The cells below are written once per block by the one operation that writes the value, and read by
// the operations that read it. The task graph orders every reader after the writer: the pool's
// counters release the writer's task and acquire it before the reader's task starts, and two
// operations of one task are in program order. So a cell needs no ordering of its own, and its loads
// and stores are `Relaxed`.

/// An audio value: its samples, a range of the instance's audio memory that is whole planes of the
/// largest block, its width, and whether it is silent this block.
///
/// A silent value is exact `+0.0`; its memory is not written and no reader looks at it: a reader is
/// given the silence buffer.
#[derive(Clone, Debug)]
pub(crate) struct AudioValue {
    pub(crate) range: Range<usize>,
    pub(crate) channels: ChannelCount,
    pub(crate) silent: Arc<AtomicBool>,
}

impl AudioValue {
    pub(crate) fn is_silent(&self) -> bool {
        self.silent.load(Ordering::Relaxed)
    }

    pub(crate) fn set_silent(&self, silent: bool) {
        self.silent.store(silent, Ordering::Relaxed);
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
    pub(crate) fn is_silent(&self) -> bool {
        match self {
            Self::Value(value) => value.is_silent(),
            Self::Silence(_) => true,
        }
    }
}

/// An event value: its slots, a range of the instance's event memory as long as its rate, and the
/// number of events stored in them this block. A value with no event is silent.
#[derive(Clone, Debug)]
pub(crate) struct EventValue {
    pub(crate) slots: Range<usize>,
    pub(crate) len: Arc<AtomicUsize>,
}

impl EventValue {
    pub(crate) fn len(&self) -> usize {
        self.len.load(Ordering::Relaxed)
    }

    pub(crate) fn set_len(&self, len: usize) {
        self.len.store(len, Ordering::Relaxed);
    }

    /// The slots that hold this block's events.
    pub(crate) fn filled(&self) -> Range<usize> {
        let len = self.len().min(self.slots.len());
        self.slots.start..self.slots.start + len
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
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Value(value) => value.len(),
            Self::Silence => 0,
        }
    }

    pub(crate) fn is_silent(&self) -> bool {
        self.len() == 0
    }
}
