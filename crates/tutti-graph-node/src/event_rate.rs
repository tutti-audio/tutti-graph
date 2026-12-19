//! [`EventRate`], the check of an event port's rate at the push, and [`EventWriter`], the write view
//! that applies it.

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
/// builds an instance, and keeps it across blocks.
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
    /// If `rate` is more than a `usize` counts: no port's buffer could hold its events either.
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

    /// Counts the events the port holds on entry against its rate: the input of an in-place port
    /// fits its rate, so none leaves, and a push after them is checked against what is left.
    pub(crate) fn count_held(&mut self) {
        let start = self.block_start.get();
        for event in self.events.as_events().iter() {
            self.rate
                .record(start.saturating_add(event.offset.get() as u64));
        }
    }

    /// Appends `item` if it keeps the events sorted and inside the block, the port has room, and the
    /// port stays within its computed rate. The checks run in that order, so the error does not
    /// depend on how many events the window already holds.
    ///
    /// # Errors
    ///
    /// The refusals of [`EventsMut::push`], and [`PushError::Full`] for an event past the rate, each
    /// carrying `item` back. An event refused past the rate is counted in
    /// [`EventRate::refused`].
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

    /// The events held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Whether no event is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// The block's length in frames: every offset is before it.
    #[must_use]
    pub fn frames(&self) -> Samples {
        self.events.frames()
    }

    /// The events held, sorted.
    #[must_use]
    pub fn as_events(&self) -> Events<'_, Ump> {
        self.events.as_events()
    }

    /// The values of the events held, to edit in place; their offsets stay.
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut Ump> {
        self.events.values_mut()
    }

    /// Keeps only the events for which `keep` is true, in order.
    pub fn retain(&mut self, keep: impl FnMut(&Timed<Ump>) -> bool) {
        self.events.retain(keep);
    }
}
