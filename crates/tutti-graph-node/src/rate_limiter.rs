//! The check that keeps an event port within its rate, and the view a node writes events through.
//!
//! A node uses [`EventWriter`]. [`RateLimiter`] and [`EventPortState`] are for code that renders a
//! graph.

use crate::rate::{FixedRate, Rate};
use tutti_buffers::MaxBlock;
use tutti_events::{Events, EventsError, EventsMut, PushError, Timed};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

/// Refuses events past a port's rate, at the moment they are pushed.
///
/// A port of rate `rate` sends at most `rate` events in any span of one largest block
/// ([`MaxBlock`]). The limiter keeps the frames of the last events, so each check takes constant
/// time and allocates nothing. A rate of zero refuses every event.
///
/// A node never makes one. The graph makes one per event port and keeps it from block to block, so
/// the limit also holds across blocks. The frames given to it must never go back.
///
/// When the graph changes, [`copy_from`](Self::copy_from) carries the kept frames into the port's
/// new limiter. A limiter with more room than its rate keeps what an earlier, larger rate let
/// through, so raising the rate again within a span still counts those events.
///
/// # Examples
///
/// ```
/// use tutti_buffers::MaxBlock;
/// use tutti_graph_node::{EventPortState, Rate, RateLimiter};
/// use tutti_units::{Frame, Samples};
/// use tutti_ump::Ump;
/// use tutti_events::Timed;
///
/// let window = MaxBlock::new(Samples::new(64)).unwrap();
/// let mut port = EventPortState::new(RateLimiter::new(Rate::new(1), window)?);
/// let mut slots = [Timed { offset: Samples::ZERO, value: Ump::default() }; 4];
///
/// let mut writer = port.writer(&mut slots, Samples::new(64), Frame::ZERO)?;
/// assert!(writer.push_at(Samples::ZERO, Ump::default()).is_ok());
/// // The second event in the same 64 frames is past the rate, and comes back in the error.
/// assert!(writer.push_at(Samples::new(1), Ump::default()).is_err());
/// assert_eq!(port.limiter().refused_count(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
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
    /// Creates a limiter for at most `rate` events in any span of `window` frames.
    ///
    /// It allocates room for `rate` frames, so call it away from the audio thread. See
    /// [`RateLimiter`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`RingTooLarge`] if `rate` is more than a `usize` counts, or than memory gives.
    pub fn new(rate: Rate, window: MaxBlock) -> Result<Self, RingTooLarge> {
        Self::with_capacity(rate, rate, window)
    }

    /// Creates a limiter with room for more frames than its rate.
    ///
    /// The room is the larger of `rate` and `capacity`. The extra is for the frames an earlier,
    /// larger rate let through, which [`copy_from`](Self::copy_from) brings over, and for
    /// [releases](Self::set_releases). It allocates, so call it away from the audio thread.
    ///
    /// # Errors
    ///
    /// Returns [`RingTooLarge`] if the larger of `rate` and `capacity` is more than a `usize`
    /// counts, or than memory gives.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::MaxBlock;
    /// use tutti_graph_node::{Rate, RateLimiter};
    /// use tutti_units::Samples;
    ///
    /// let window = MaxBlock::new(Samples::new(64)).unwrap();
    /// let limiter = RateLimiter::with_capacity(Rate::new(2), Rate::new(10), window)?;
    /// assert_eq!(limiter.capacity(), 10);
    /// # Ok::<(), tutti_graph_node::RingTooLarge>(())
    /// ```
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

    /// Lets `releases` more events through in each span, as far as there is room.
    ///
    /// It is for a node's [final call](crate::Declaration::set_final_call).
    /// [`FixedRate::ZERO`] takes it back.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::MaxBlock;
    /// use tutti_graph_node::{FixedRate, Rate, RateLimiter};
    /// use tutti_units::Samples;
    ///
    /// let window = MaxBlock::new(Samples::new(64)).unwrap();
    /// let mut limiter = RateLimiter::with_capacity(Rate::new(1), Rate::new(3), window)?;
    /// limiter.set_releases(FixedRate::new(2).unwrap());
    /// # Ok::<(), tutti_graph_node::RingTooLarge>(())
    /// ```
    pub fn set_releases(&mut self, releases: FixedRate) {
        self.releases = usize::try_from(releases.get()).unwrap_or(usize::MAX);
    }

    /// Replaces the kept frames with the newest of `other`'s, as many as fit here.
    ///
    /// The count of refused events stays. It allocates nothing.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::MaxBlock;
    /// use tutti_graph_node::{Rate, RateLimiter};
    /// use tutti_units::Samples;
    ///
    /// let window = MaxBlock::new(Samples::new(64)).unwrap();
    /// let old = RateLimiter::new(Rate::new(4), window)?;
    /// let mut new = RateLimiter::new(Rate::new(8), window)?;
    /// new.copy_from(&old);
    /// assert_eq!(new.capacity(), 8);
    /// # Ok::<(), tutti_graph_node::RingTooLarge>(())
    /// ```
    pub fn copy_from(&mut self, other: &Self) {
        let skip = other.len.saturating_sub(self.frames.len());
        self.head = 0;
        self.len = 0;
        for frame in other.kept_frames().skip(skip) {
            self.record(frame);
        }
    }

    /// Returns how many frames it has room for.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.frames.len()
    }

    /// The frames kept, oldest first.
    fn kept_frames(&self) -> impl Iterator<Item = u64> + '_ {
        let slots = self.frames.len().max(1);
        (0..self.len).filter_map(move |i| self.frames.get((self.head + i) % slots).copied())
    }

    /// Counts events already stored at `offsets` in a block that starts at `block_start` against
    /// the rate, as if each had been pushed.
    pub(crate) fn count(&mut self, offsets: impl Iterator<Item = Samples>, block_start: Frame) {
        for offset in offsets {
            self.record(block_start.get().saturating_add(offset.get() as u64));
        }
    }

    /// Returns how many events were refused past the rate since the limiter was made.
    ///
    /// The count is never cleared.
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

/// What is kept about one event port between blocks: how many events are stored, and its limiter.
///
/// Code that renders a graph sets the count before each call (zero for an output, the input's count
/// for an in-place port) and reads it after. See [`RateLimiter`] for an example.
#[derive(Clone, Debug)]
pub struct EventPortState {
    len: usize,
    limiter: RateLimiter,
}

impl EventPortState {
    /// Creates a port with no event stored, checked by `limiter`.
    ///
    /// See [`RateLimiter`] for an example.
    #[must_use]
    pub const fn new(limiter: RateLimiter) -> Self {
        Self { len: 0, limiter }
    }

    /// Returns the number of events stored.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns whether no event is stored.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Sets the number of events stored in the port's buffer.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::MaxBlock;
    /// use tutti_graph_node::{EventPortState, Rate, RateLimiter};
    /// use tutti_units::Samples;
    ///
    /// let window = MaxBlock::new(Samples::new(64)).unwrap();
    /// let mut port = EventPortState::new(RateLimiter::new(Rate::new(4), window)?);
    /// port.set_len(2);
    /// assert_eq!(port.len(), 2);
    /// # Ok::<(), tutti_graph_node::RingTooLarge>(())
    /// ```
    pub const fn set_len(&mut self, len: usize) {
        self.len = len;
    }

    /// Returns the port's limiter.
    #[must_use]
    pub const fn limiter(&self) -> &RateLimiter {
        &self.limiter
    }

    /// Returns the port's limiter, to change it.
    pub const fn limiter_mut(&mut self) -> &mut RateLimiter {
        &mut self.limiter
    }

    /// Returns a writer over `slots`, the port's buffer, for a block of `frames` frames.
    ///
    /// `block_start` is the frame the block starts at. Pushes are kept to the port's rate, as
    /// through [`Io::event_output`](crate::Io::event_output). It is for code that renders a graph
    /// and lends a port outside an [`Io`](crate::Io). See [`RateLimiter`] for an example.
    ///
    /// # Errors
    ///
    /// Returns an [`EventsError`] if the events the port already holds do not fit: see
    /// [`EventsMut::new`].
    pub fn writer<'a>(
        &'a mut self,
        slots: &'a mut [Timed<Ump>],
        frames: Samples,
        block_start: Frame,
    ) -> Result<EventWriter<'a>, EventsError> {
        let events = EventsMut::new(slots, &mut self.len, frames)?;
        Ok(EventWriter::new(events, &mut self.limiter, block_start))
    }

    // The count and the rate limiter, borrowed apart.
    pub(crate) const fn parts(&mut self) -> (&mut usize, &mut RateLimiter) {
        (&mut self.len, &mut self.limiter)
    }
}

/// The events of one port in one block, which a node adds to in order.
///
/// A node gets one from [`Io::event_output`](crate::Io::event_output) or
/// [`Io::event_in_place`](crate::Io::event_in_place). A push past the port's rate fails at once
/// and hands the event back.
///
/// # Examples
///
/// ```
/// use tutti_graph_node::{EventOutput, Io, Processor};
/// use tutti_ump::Ump;
/// use tutti_units::Samples;
///
/// struct Note(EventOutput);
///
/// impl Processor<f32> for Note {
///     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
///         let mut events = io.event_output(self.0);
///         let note_on = Ump::masked([0x2090_3C64, 0, 0, 0]);
///         if events.push_at(Samples::ZERO, note_on).is_err() {
///             // Past the rate, or no room: count it, or try in the next block.
///         }
///     }
/// }
/// ```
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

    /// Adds an event, if it keeps the events in order and within the block and the port's rate.
    ///
    /// # Errors
    ///
    /// Each error hands `item` back:
    ///
    /// - [`PushError::PastBlock`] if its offset is not before the end of the block;
    /// - [`PushError::OutOfOrder`] if it is before the last event's offset;
    /// - [`PushError::Full`] if the rate or the buffer has no room. A push refused by the rate is
    ///   counted in [`RateLimiter::refused_count`].
    ///
    /// The first two are reported whether or not there is room. A graph gives a port at least as
    /// many slots as its rate, so an event within the rate always fits.
    ///
    /// See [`EventWriter`] for an example.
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

    /// Adds `event` at `offset` frames into the block. It is [`push`](Self::push) of a [`Timed`].
    ///
    /// # Errors
    ///
    /// As [`push`](Self::push). See [`EventWriter`] for an example.
    pub fn push_at(&mut self, offset: Samples, event: Ump) -> Result<(), PushError<Ump>> {
        self.push(Timed {
            offset,
            value: event,
        })
    }

    /// Returns the room left in the buffer. The rate may refuse a push before the room runs out.
    #[must_use]
    pub fn remaining(&self) -> usize {
        self.events.remaining()
    }

    /// Returns the number of events stored.
    #[must_use]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Returns whether no event is stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Returns the block's length in frames. Every offset is before it.
    #[must_use]
    pub fn frames(&self) -> Samples {
        self.events.frames()
    }

    /// Returns the stored events, in order.
    #[must_use]
    pub fn as_events(&self) -> Events<'_, Ump> {
        self.events.as_events()
    }

    /// Returns the stored events' messages, to change in place. Their offsets stay.
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut Ump> {
        self.events.values_mut()
    }

    /// Keeps only the events for which `keep` returns `true`, in order.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::{EventInPlace, Io, Processor};
    ///
    /// /// Drops every note off.
    /// struct NoRelease(EventInPlace);
    ///
    /// impl Processor<f32> for NoRelease {
    ///     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
    ///         let mut events = io.event_in_place(self.0);
    ///         events.retain(|event| (event.value.words()[0] >> 20) & 0xF != 0x8);
    ///     }
    /// }
    /// ```
    pub fn retain(&mut self, keep: impl FnMut(&Timed<Ump>) -> bool) {
        self.events.retain(keep);
    }
}

/// A [`RateLimiter`] could not be made: its rate needs more memory than there is.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[error("a rate ring of {slots} frames is larger than memory gives")]
pub struct RingTooLarge {
    slots: u64,
    #[source]
    source: RingSizeError,
}

impl RingTooLarge {
    /// Returns how many frames it needed room for.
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
