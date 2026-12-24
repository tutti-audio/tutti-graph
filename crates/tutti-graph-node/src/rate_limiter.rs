//! [`RateLimiter`], the check of an event port's rate at the push, [`EventPortState`], what the
//! renderer keeps of an event port between calls, and [`EventWriter`], the write view that applies
//! the rate.

use crate::rate::{FixedRate, Rate};
use tutti_buffers::MaxBlock;
use tutti_events::{Events, EventsError, EventsMut, PushError, Timed};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

/// The frames of the last events an event port emitted, so that an event past the port's rate is
/// refused when it is pushed.
///
/// A port of rate `rate` emits at most `rate` events in any window of [`MaxBlock`] consecutive frames.
/// The rate keeps the frames of its last events in a ring made with it, of at least `rate` slots, so a
/// check and a record take constant time and allocate nothing. An event is refused when the `rate`th
/// newest frame kept is less than a window before it, which is when it would be the `rate + 1`th in a
/// window; a rate of zero refuses every event. The frames it is given never go back.
///
/// The window spans blocks and plans: the renderer keeps the rate across blocks, and when it adopts
/// a new plan it copies the frames into the port's new rate with [`copy_from`](Self::copy_from). A
/// ring larger than its rate keeps the frames a larger earlier rate admitted, so a rate that is
/// raised again within a window still counts them.
#[derive(Clone, Debug)]
pub struct RateLimiter {
    /// The frames of the events kept, a ring of at least `rate` slots, the oldest at `head`.
    frames: Box<[u64]>,
    head: usize,
    len: usize,
    /// The events allowed in a window.
    rate: usize,
    /// The events allowed on top of `rate`, for a node's final call.
    releases: usize,
    window: u64,
    refused: u64,
}

impl RateLimiter {
    /// The rate of a port that emits at most `rate` events in any window of `window` frames.
    ///
    /// It allocates the ring of `rate` frames, on the control side.
    ///
    /// # Errors
    ///
    /// [`RingTooLarge`] if `rate` is more than a `usize` counts, or than memory gives.
    pub fn new(rate: Rate, window: MaxBlock) -> Result<Self, RingTooLarge> {
        Self::with_capacity(rate, rate, window)
    }

    /// The rate of a port that emits at most `rate` events in any window of `window` frames, with a
    /// ring of the larger of `rate` and `capacity` frames: room for the frames an earlier, larger
    /// rate admitted, which [`copy_from`](Self::copy_from) brings over.
    ///
    /// It allocates the ring, on the control side.
    ///
    /// # Errors
    ///
    /// [`RingTooLarge`] if the larger of `rate` and `capacity` is more than a `usize` counts, or
    /// than memory gives.
    pub fn with_capacity(
        rate: Rate,
        capacity: Rate,
        window: MaxBlock,
    ) -> Result<Self, RingTooLarge> {
        let slots = rate.get().max(capacity.get());
        let too_large = |source: RingSizeError| RingTooLarge { slots, source };
        let count =
            |rate: Rate| usize::try_from(rate.get()).map_err(|error| too_large(error.into()));
        let (rate, slots_len) = (count(rate)?, count(capacity)?.max(count(rate)?));
        let mut frames = Vec::new();
        frames
            .try_reserve_exact(slots_len)
            .map_err(|error| too_large(error.into()))?;
        frames.resize(slots_len, 0);
        Ok(Self {
            frames: frames.into_boxed_slice(),
            head: 0,
            len: 0,
            rate,
            releases: 0,
            window: window.samples().get() as u64,
            refused: 0,
        })
    }

    /// Allows `releases` events in a window on top of the rate, as far as the ring has slots for:
    /// the room of a node's [final call](crate::Declaration::set_final_call).
    /// [`FixedRate::ZERO`] takes it back.
    pub fn set_releases(&mut self, releases: FixedRate) {
        self.releases = usize::try_from(releases.get()).unwrap_or(usize::MAX);
    }

    /// Replaces the frames kept with the newest of `other`'s, as many as this ring holds, so the
    /// window of the port spans the change of plan. A frame a whole window old is kept too: it can
    /// never refuse an event. The count of refusals is kept. It allocates nothing.
    pub fn copy_from(&mut self, other: &Self) {
        let skip = other.len.saturating_sub(self.frames.len());
        self.head = 0;
        self.len = 0;
        for frame in other.kept_frames().skip(skip) {
            self.record(frame);
        }
    }

    /// The number of slots of the ring.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.frames.len()
    }

    /// The frames kept, oldest first.
    fn kept_frames(&self) -> impl Iterator<Item = u64> + '_ {
        let slots = self.frames.len().max(1);
        (0..self.len).filter_map(move |i| self.frames.get((self.head + i) % slots).copied())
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
    pub const fn refused_count(&self) -> u64 {
        self.refused
    }

    /// Whether an event at `frame` stays within the limit, the rate and the releases allowed on top
    /// of it: fewer events than the limit are kept, or the limit-th newest kept is a whole window
    /// before `frame`.
    fn can_take(&self, frame: u64) -> bool {
        let slots = self.frames.len();
        let limit = self.rate.saturating_add(self.releases).min(slots);
        if limit == 0 {
            return false;
        }
        if self.len < limit {
            return true;
        }
        self.frames
            .get((self.head + self.len - limit) % slots)
            .is_some_and(|&kth| frame.saturating_sub(kth) >= self.window)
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
/// slots and the port's [`RateLimiter`].
///
/// The renderer sets the count before a call (zero for an output, the input's count for an
/// in-place port) and reads it after; the limiter lives across blocks.
#[derive(Clone, Debug)]
pub struct EventPortState {
    len: usize,
    limiter: RateLimiter,
}

impl EventPortState {
    /// A port with no event stored, checked by `limiter`.
    #[must_use]
    pub const fn new(limiter: RateLimiter) -> Self {
        Self { len: 0, limiter }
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

    /// The port's rate limiter.
    #[must_use]
    pub const fn limiter(&self) -> &RateLimiter {
        &self.limiter
    }

    /// The port's rate limiter, to change: the renderer copies a plan's frames into the next plan's with it.
    pub const fn limiter_mut(&mut self) -> &mut RateLimiter {
        &mut self.limiter
    }

    /// The count and the rate limiter, borrowed apart.
    /// The writer over `slots`, the port's, in a block of `frames` frames that starts at
    /// `block_start`: a push is kept to the port's rate, as one through
    /// [`Io::event_output`](crate::Io::event_output) is. The renderer's, for a port it lends outside
    /// an `Io`.
    ///
    /// # Errors
    ///
    /// [`EventsError`] when the events the port holds are not a block's: see [`EventsMut::new`].
    pub fn writer<'a>(
        &'a mut self,
        slots: &'a mut [Timed<Ump>],
        frames: Samples,
        block_start: Frame,
    ) -> Result<EventWriter<'a>, EventsError> {
        let events = EventsMut::new(slots, &mut self.len, frames)?;
        Ok(EventWriter::new(events, &mut self.limiter, block_start))
    }

    pub(crate) const fn parts(&mut self) -> (&mut usize, &mut RateLimiter) {
        (&mut self.len, &mut self.limiter)
    }
}

/// The write view of an event port: the block's events, which a node appends to in order.
///
/// A push is checked against the port's computed rate before it is stored, so a node that emits too
/// many events is told at the push, with the event given back, and not after its call.
#[derive(Debug)]
pub struct EventWriter<'a> {
    events: EventsMut<'a, Ump>,
    limiter: &'a mut RateLimiter,
    block_start: Frame,
}

impl<'a> EventWriter<'a> {
    /// The writer over `events` of a block that starts at `block_start`, checked against `limiter`.
    pub(crate) fn new(
        events: EventsMut<'a, Ump>,
        limiter: &'a mut RateLimiter,
        block_start: Frame,
    ) -> Self {
        Self {
            events,
            limiter,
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
    /// is counted in [`RateLimiter::refused_count`].
    pub fn push(&mut self, item: Timed<Ump>) -> Result<(), PushError<Ump>> {
        let frame = self
            .block_start
            .get()
            .saturating_add(item.offset.get() as u64);
        if !self.limiter.can_take(frame) {
            if item.offset >= self.events.frames() {
                return Err(PushError::PastBlock(item));
            }
            let last = self.events.as_events().iter().next_back().map(|e| e.offset);
            if last.is_some_and(|last| item.offset < last) {
                return Err(PushError::OutOfOrder(item));
            }
            self.limiter.refused = self.limiter.refused.saturating_add(1);
            return Err(PushError::Full(item));
        }
        self.events.push(item)?;
        self.limiter.record(frame);
        Ok(())
    }

    /// Pushes `event` at `offset` frames into the block: [`push`](Self::push) of a [`Timed`].
    ///
    /// # Errors
    ///
    /// As [`push`](Self::push).
    pub fn push_at(&mut self, offset: Samples, event: Ump) -> Result<(), PushError<Ump>> {
        self.push(Timed {
            offset,
            value: event,
        })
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

/// Why [`RateLimiter::new`] made no rate: its ring of `slots` frames is more than a `usize` counts, or
/// than memory gives.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[error("a rate ring of {slots} frames is larger than memory gives")]
pub struct RingTooLarge {
    slots: u64,
    #[source]
    source: RingSizeError,
}

impl RingTooLarge {
    /// The frames the ring needed.
    #[must_use]
    pub const fn slots(&self) -> u64 {
        self.slots
    }
}

/// What refused a ring: its length past a `usize`, or the allocator.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
enum RingSizeError {
    #[error(transparent)]
    Count(#[from] core::num::TryFromIntError),
    #[error(transparent)]
    Reserve(#[from] std::collections::TryReserveError),
}
