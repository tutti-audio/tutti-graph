//! [`EventRate`], the check of an event port's rate at the push, [`EventPortState`], what the
//! renderer keeps of an event port between calls, and [`EventWriter`], the write view that applies
//! the rate.

use crate::rate::Rate;
use tutti_buffers::MaxBlock;
use tutti_events::{Events, EventsMut, PushError, Timed};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

/// The frames of the last events an event port emitted, so that an event past the port's rate is
/// refused when it is pushed.
///
/// A port of rate `κ` emits at most `κ` events in any window of [`MaxBlock`] consecutive frames.
/// The rate keeps the frames of its last `κ` events in a ring made with it, so a check and a record
/// take constant time and allocate nothing; an event is refused when it would be the `κ + 1`th in a
/// window, and a rate of zero refuses every event. The renderer makes one per event port when it
/// builds an instance, and keeps it across blocks. The frames it is given never go back: a render's
/// frame count only rises, and a new render is a new instance with new rates.
#[derive(Clone, Debug)]
pub struct EventRate {
    /// The frames of the events kept, a ring of `κ` slots, the oldest at `head`.
    frames: Box<[u64]>,
    head: usize,
    len: usize,
    window: u64,
    refused: u64,
}

impl EventRate {
    /// The rate of a port that emits at most `rate` events in any window of `window` frames.
    ///
    /// It allocates the ring of `rate` frames, on the control side.
    ///
    /// # Panics
    ///
    /// If `rate` is more than a `usize` counts, or than memory holds: the ring cannot be allocated,
    /// and no port's buffer of that many events could be either.
    #[must_use]
    pub fn new(rate: Rate, window: MaxBlock) -> Self {
        let slots = usize::try_from(rate.get()).expect("a rate a buffer can hold");
        Self {
            frames: vec![0; slots].into_boxed_slice(),
            head: 0,
            len: 0,
            window: window.samples().get() as u64,
            refused: 0,
        }
    }

    /// Counts events already stored at `offsets` in a block that starts at `block_start` against the
    /// rate, as if each had been pushed.
    pub(crate) fn count(&mut self, offsets: impl Iterator<Item = Samples>, block_start: Frame) {
        for offset in offsets {
            self.record(block_start.get().saturating_add(offset.get() as u64));
        }
    }

    /// The events refused past the rate since the rate was made: cumulative, never cleared.
    #[must_use]
    pub const fn refused(&self) -> u64 {
        self.refused
    }

    /// Whether an event at `frame` stays within the rate: fewer than `κ` events are kept, or the
    /// oldest of the `κ` kept is a whole window before `frame`.
    fn allows(&self, frame: u64) -> bool {
        if self.len < self.frames.len() {
            return true;
        }
        self.frames
            .get(self.head)
            .is_some_and(|&oldest| frame.saturating_sub(oldest) >= self.window)
    }

    /// Keeps `frame` as the newest event, dropping the oldest when the ring is full.
    fn record(&mut self, frame: u64) {
        let slots = self.frames.len();
        if slots == 0 {
            return;
        }
        if self.len < slots {
            if let Some(slot) = self.frames.get_mut((self.head + self.len) % slots) {
                *slot = frame;
            }
            self.len += 1;
        } else {
            if let Some(slot) = self.frames.get_mut(self.head) {
                *slot = frame;
            }
            self.head = (self.head + 1) % slots;
        }
    }
}

/// What the renderer keeps of one event port of a node: the number of events stored in the port's
/// slots and the port's [`EventRate`].
///
/// The renderer sets the count before a call (zero for an output, the input's count for an
/// in-place port) and reads it after; the rate lives across blocks.
#[derive(Clone, Debug)]
pub struct EventPortState {
    len: usize,
    rate: EventRate,
}

impl EventPortState {
    /// A port with no event stored and the rate `rate`.
    #[must_use]
    pub const fn new(rate: EventRate) -> Self {
        Self { len: 0, rate }
    }

    /// The number of events stored in the port's slots.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether no event is stored.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Sets the number of events stored in the port's slots.
    pub const fn set_len(&mut self, len: usize) {
        self.len = len;
    }

    /// The port's rate.
    #[must_use]
    pub const fn rate(&self) -> &EventRate {
        &self.rate
    }

    /// The count and the rate, borrowed apart.
    pub(crate) const fn parts(&mut self) -> (&mut usize, &mut EventRate) {
        (&mut self.len, &mut self.rate)
    }
}

/// The write view of an event port: the block's events, which a node appends to in order.
///
/// A push is checked against the port's computed rate before it is stored, so a node that emits too
/// many events is told at the push, with the event given back, and not after its call.
#[derive(Debug)]
pub struct EventWriter<'a> {
    events: EventsMut<'a, Ump>,
    rate: &'a mut EventRate,
    block_start: Frame,
}

impl<'a> EventWriter<'a> {
    /// The writer over `events` of a block that starts at `block_start`, checked against `rate`.
    pub(crate) fn new(
        events: EventsMut<'a, Ump>,
        rate: &'a mut EventRate,
        block_start: Frame,
    ) -> Self {
        Self {
            events,
            rate,
            block_start,
        }
    }

    /// Appends `item` if it keeps the events sorted and inside the block, the port has room, and the
    /// port stays within its computed rate.
    ///
    /// An event past the block or out of order is refused as such whether or not the rate has room,
    /// so the error does not depend on how many events the window holds. The renderer gives a port
    /// at least as many slots as its rate, so an event the rate allows always has room.
    ///
    /// # Errors
    ///
    /// [`PushError::PastBlock`] and [`PushError::OutOfOrder`], and [`PushError::Full`] for an event
    /// past the rate or past the slots, each carrying `item` back. An event refused past the rate
    /// is counted in [`EventRate::refused`].
    pub fn push(&mut self, item: Timed<Ump>) -> Result<(), PushError<Ump>> {
        let frame = self
            .block_start
            .get()
            .saturating_add(item.offset.get() as u64);
        if !self.rate.allows(frame) {
            if item.offset >= self.events.frames() {
                return Err(PushError::PastBlock(item));
            }
            let last = self.events.as_events().iter().next_back().map(|e| e.offset);
            if last.is_some_and(|last| item.offset < last) {
                return Err(PushError::OutOfOrder(item));
            }
            self.rate.refused = self.rate.refused.saturating_add(1);
            return Err(PushError::Full(item));
        }
        self.events.push(item)?;
        self.rate.record(frame);
        Ok(())
    }

    /// The room left in the port's buffer. The rate may refuse a push before the room runs out.
    #[must_use]
    pub fn remaining(&self) -> usize {
        self.events.remaining()
    }

    /// The events stored.
    #[must_use]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Whether no event is stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// The block's length in frames: every offset is before it.
    #[must_use]
    pub fn frames(&self) -> Samples {
        self.events.frames()
    }

    /// The events stored, sorted.
    #[must_use]
    pub fn as_events(&self) -> Events<'_, Ump> {
        self.events.as_events()
    }

    /// The values of the events stored, to edit in place; their offsets stay.
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut Ump> {
        self.events.values_mut()
    }

    /// Keeps only the events for which `keep` is true, in order.
    pub fn retain(&mut self, keep: impl FnMut(&Timed<Ump>) -> bool) {
        self.events.retain(keep);
    }
}
