//! The delay lines: an audio ring and an event list for each line source, which outlive the
//! instances that use them, and [`LineStorage`], which keeps them on the control side.
//!
//! A line is fed once per block by the operation right after its feeder, and read by its delays
//! after that. Its state is in an `AtomicRefCell`: the feed borrows it to write, a delay to read,
//! and the plan proves the two never meet.

use atomic_refcell::AtomicRefCell;
use bytemuck::Zeroable;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tutti_buffers::{ChannelCount, Float, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_graph_memory::{Buffer, ForeignAllocation, Memory};
use tutti_graph_node::EventSource;
use tutti_graph_spec::{AudioLineSource, GenerationRange, Port};
use tutti_rt_metrics::SharedCounterWriter;
use tutti_rt_seqlock::Generation;
use tutti_ump::Ump;
use tutti_units::Samples;

/// The ring of an audio delay line: `capacity` frames of each of `channels` planes, frame `u` in
/// slot `u % capacity`.
///
/// One ring is used by every instance of its line while it is wide and long enough, so a plan that
/// only moves a delay keeps the line's contents. A line that must be longer gets a larger ring that
/// reads the frames before its first feed from the ring before it, until its delays no longer reach
/// them.
pub(crate) struct AudioRing<F: Float> {
    capacity: usize,
    /// The rings in the chain from this one back, this one included, when it was built.
    depth: usize,
    channels: ChannelCount,
    state: AtomicRefCell<AudioRingState<F>>,
}

struct AudioRingState<F: Float> {
    /// The planes, one after another, each `capacity` frames.
    data: Buffer<F>,
    /// The first frame fed to this ring; `None` before its first feed.
    switch: Option<u64>,
    /// The frame after the last frame fed.
    fed_end: u64,
    /// The frame after the last block fed as sound: every frame from here on is zero in the ring.
    sound_until: u64,
    /// The ring this one replaced, read for the frames before `switch`.
    older: Option<Arc<AudioRing<F>>>,
}

impl<F: Float> AudioRingState<F> {
    /// Links past the older rings that were never fed, to the ring they would have read: a ring
    /// never fed holds nothing. `LineStorage` keeps a clone of each, so neither the drop nor the
    /// clone frees.
    fn link_past_unfed_rings(&mut self) {
        while let Some(next) = self.older.as_ref().and_then(|older| {
            let older = older.state.borrow();
            older.switch.is_none().then(|| older.older.clone())
        }) {
            self.older = next;
        }
    }
}

impl<F: Float> AudioRing<F> {
    /// A ring of `capacity` frames of `channels` over `data`, which is zeros and holds them, after
    /// `older`.
    pub(crate) fn new(
        data: Buffer<F>,
        channels: ChannelCount,
        capacity: usize,
        older: Option<Arc<Self>>,
    ) -> Arc<Self> {
        let depth = older.as_ref().map_or(1, |older| older.depth + 1);
        Arc::new(Self {
            capacity,
            depth,
            channels,
            state: AtomicRefCell::new(AudioRingState {
                data,
                switch: None,
                fed_end: 0,
                sound_until: 0,
                older,
            }),
        })
    }

    /// Whether this ring holds a line of `length` frames at `channels`, with `block` frames being
    /// fed.
    pub(crate) fn fits(&self, channels: ChannelCount, length: usize, block: usize) -> bool {
        self.channels == channels && self.capacity >= length + block
    }

    /// Feeds `frames` frames starting at frame `start`: the planes of `source`, or silence. The
    /// link to the older ring is let go once no delay of this ring can reach before `switch`.
    pub(crate) fn feed(&self, start: u64, frames: usize, source: Option<Planes<'_, F>>) {
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        if state.switch.is_none() {
            state.link_past_unfed_rings();
        }
        let switch = *state.switch.get_or_insert(start);
        // A delay of this ring reaches back at most its capacity: once it is fed that far past the
        // switch, no plan that keeps the ring reads before the switch, however long its line.
        if state.older.is_some() && start >= switch.saturating_add(self.capacity as u64) {
            // `LineStorage` keeps a clone of every replaced ring, so this drop never frees it.
            state.older = None;
        }
        self.write(state, start, frames, source);
        state.fed_end = start + frames as u64;
    }

    /// Writes the block into the ring's planes: `source`'s planes, or zeros.
    fn write(
        &self,
        state: &mut AudioRingState<F>,
        start: u64,
        frames: usize,
        source: Option<Planes<'_, F>>,
    ) {
        let capacity = self.capacity;
        match source {
            Some(planes) => {
                for (channel, plane) in planes.iter().enumerate() {
                    let ring = ring_plane(state.data.as_mut_slice(), channel, capacity);
                    write_wrapped(ring, start, frames, Some(plane));
                }
                state.sound_until = start + frames as u64;
            }
            // A ring that has taken a whole ring of silence since its last sound is zeros already.
            None if start < state.sound_until.saturating_add(capacity as u64) => {
                for channel in 0..self.channels.count() {
                    let ring = ring_plane(state.data.as_mut_slice(), channel, capacity);
                    write_wrapped(ring, start, frames, None);
                }
            }
            None => {}
        }
    }

    /// Whether the `frames` frames that a delay of `length` reads at block start `start` may hold
    /// sound.
    pub(crate) fn has_sound(&self, start: u64, frames: usize, length: usize) -> bool {
        let span = ReadSpan::new(start, frames, length);
        let mut sound = false;
        self.walk(span.first, span.end, &mut |segment| {
            if let Segment::Copy { from, ring, .. } = segment {
                sound |= from < ring.sound_until;
            }
        });
        sound
    }

    /// Writes into `target` the `frames` frames that a delay of `length` reads at block start
    /// `start`: frame `start + i - length` of the stream, or silence where no ring has it.
    pub(crate) fn read(
        &self,
        start: u64,
        frames: usize,
        length: usize,
        target: &mut PlanesMut<'_, F>,
    ) {
        let span = ReadSpan::new(start, frames, length);
        for plane in target.iter_mut() {
            plane.get_mut(..span.lead).unwrap_or_default().fill(F::ZERO);
        }
        let index = |frame: u64| span.lead + (frame - span.first) as usize;
        self.walk(span.first, span.end, &mut |segment| match segment {
            Segment::Copy {
                from,
                to,
                ring,
                capacity,
            } => {
                for (channel, plane) in target.iter_mut().enumerate() {
                    let data = ring.data.as_slice();
                    let data = data.get(channel * capacity..(channel + 1) * capacity);
                    let out = plane.get_mut(index(from)..index(to)).unwrap_or_default();
                    read_wrapped(data.unwrap_or_default(), from, out);
                }
            }
            Segment::Zero { from, to } => {
                for plane in target.iter_mut() {
                    plane
                        .get_mut(index(from)..index(to))
                        .unwrap_or_default()
                        .fill(F::ZERO);
                }
            }
        });
    }

    /// Visits the frames `from..to` of the stream, newest ring first: what this ring holds, then
    /// silence for what it has let go, then the older ring for the frames before its first feed.
    /// The chain holds only rings that were fed, as a first feed links past the rest; each link
    /// goes once no delay of its ring reaches past it. Every ring of a chain has the width of the
    /// newest.
    ///
    /// The chain is walked by a loop of at most `depth` steps, the length it had when this ring was
    /// built.
    fn walk(&self, from: u64, to: u64, visit: &mut impl FnMut(Segment<'_, F>)) {
        let mut to = to;
        let mut older: Option<Arc<Self>> = None;
        for _ in 0..self.depth {
            if from >= to {
                return;
            }
            let ring = older.as_deref().unwrap_or(self);
            let next = {
                let state = ring.state.borrow();
                let high = ring.visit_own(&state, from, to, visit);
                // Frames before this ring's first feed are the older ring's.
                match (high, &state.older) {
                    (Some(high), Some(older)) => Some((Arc::clone(older), high)),
                    (Some(high), None) => {
                        visit(Segment::Zero { from, to: high });
                        None
                    }
                    (None, _) => None,
                }
            };
            match next {
                Some((ring, high)) => {
                    older = Some(ring);
                    to = high;
                }
                None => return,
            }
        }
    }

    /// Visits the frames of `from..to` that this ring holds or has let go, and returns the end of
    /// the frames before its first feed, which an older ring reads, when there are any.
    fn visit_own(
        &self,
        state: &AudioRingState<F>,
        from: u64,
        to: u64,
        visit: &mut impl FnMut(Segment<'_, F>),
    ) -> Option<u64> {
        let Some(switch) = state.switch else {
            return Some(to);
        };
        let kept = switch.max(state.fed_end.saturating_sub(self.capacity as u64));
        // Frames this ring holds. A delay reads no frame past the frames fed, as its feeder comes first.
        let (low, high) = (from.max(kept), to.min(state.fed_end));
        if low < high {
            visit(Segment::Copy {
                from: low,
                to: high,
                ring: state,
                capacity: self.capacity,
            });
        }
        // Frames not fed yet: none, when the feeder came first.
        let low = from.max(state.fed_end);
        if low < to {
            visit(Segment::Zero { from: low, to });
        }
        // Frames fed here that the ring has let go.
        let (low, high) = (from.max(switch), to.min(kept));
        if low < high {
            visit(Segment::Zero {
                from: low,
                to: high,
            });
        }
        let high = to.min(switch);
        (from < high).then_some(high)
    }
}

/// The frames of the stream a delay reads in one block: the first `lead` frames of the block are
/// before frame 0 and silent, and the rest are frames `first..end`.
struct ReadSpan {
    lead: usize,
    first: u64,
    end: u64,
}

impl ReadSpan {
    fn new(start: u64, frames: usize, length: usize) -> Self {
        let (frames, length) = (frames as u64, length as u64);
        let lead = length.saturating_sub(start).min(frames);
        Self {
            lead: lead as usize,
            first: start.saturating_sub(length),
            end: (start + frames).saturating_sub(length),
        }
    }
}

/// A span of frames a delay reads: from one ring, or silence.
enum Segment<'a, F: Float> {
    Copy {
        from: u64,
        to: u64,
        ring: &'a AudioRingState<F>,
        /// The capacity of that ring, which an older ring of the chain does not share.
        capacity: usize,
    },
    Zero {
        from: u64,
        to: u64,
    },
}

/// Writes `frames` frames of `source`, or zeros when it is `None`, into `ring` from slot
/// `start % ring.len()`, wrapping once: a block is never longer than the ring.
fn write_wrapped<F: Float>(ring: &mut [F], start: u64, frames: usize, source: Option<&[F]>) {
    let len = ring.len();
    if len == 0 {
        return;
    }
    let first = (start % len as u64) as usize;
    let frames = frames.min(len);
    let (tail, head) = ring.split_at_mut(first);
    let (now, then) = (frames.min(head.len()), frames.saturating_sub(head.len()));
    match source {
        Some(source) => {
            let (early, late) = source.split_at(now.min(source.len()));
            head.iter_mut()
                .zip(early)
                .for_each(|(slot, sample)| *slot = *sample);
            tail.iter_mut()
                .zip(late)
                .take(then)
                .for_each(|(slot, sample)| *slot = *sample);
        }
        None => {
            head.get_mut(..now).unwrap_or_default().fill(F::ZERO);
            tail.get_mut(..then).unwrap_or_default().fill(F::ZERO);
        }
    }
}

/// Reads `target.len()` frames from `ring` from slot `start % ring.len()`, wrapping once.
fn read_wrapped<F: Float>(ring: &[F], start: u64, target: &mut [F]) {
    let len = ring.len();
    if len == 0 {
        return;
    }
    let first = (start % len as u64) as usize;
    let (tail, head) = ring.split_at(first);
    let (now, then) = target.split_at_mut(target.len().min(head.len()));
    now.iter_mut()
        .zip(head)
        .for_each(|(sample, slot)| *sample = *slot);
    then.iter_mut()
        .zip(tail)
        .for_each(|(sample, slot)| *sample = *slot);
}

/// The plane of `channel` in the data of a ring of `capacity` frames.
fn ring_plane<F>(data: &mut [F], channel: usize, capacity: usize) -> &mut [F] {
    data.get_mut(channel * capacity..(channel + 1) * capacity)
        .unwrap_or_default()
}

/// An event a line keeps.
#[derive(Clone, Copy, Zeroable)]
pub(crate) struct StoredEvent {
    /// The frame it was fed at.
    frame: u64,
    /// The raw generation of the plan that fed it: a stored event is zeroable, a `Generation` is
    /// not.
    generation: u32,
    event: Ump,
}

/// What keeping an event in a block depends on: the block's `start`, the line's `length`, the
/// `capacity` of the list and where a lost event is counted.
#[derive(Clone, Copy)]
struct KeepLimits<'a> {
    start: u64,
    length: u64,
    capacity: usize,
    lost: &'a SharedCounterWriter<u64>,
}

/// The list of an event delay line: the events fed, with the frame each was fed at and the plan
/// that fed it, oldest first, in a ring of `capacity` slots. A delay delivers only the events of
/// the plans its wire was in.
pub(crate) struct EventList {
    capacity: usize,
    /// The line's length in the plan that made the list.
    length: u64,
    /// The plans whose events the delays of that plan deliver: of the older list, the list takes
    /// only those.
    wire_generations: Box<[GenerationRange]>,
    state: AtomicRefCell<EventListState>,
}

struct EventListState {
    /// Each event kept.
    kept: Buffer<StoredEvent>,
    head: usize,
    len: usize,
    /// The longest length the line has had: an event is kept this long while there is room, so a
    /// longer delay finds it. A full list lets go first of the events no delay of the line's
    /// present length reaches.
    horizon: u64,
    /// The list this one replaced, whose events and horizon the adoption of its instance takes.
    older: Option<Arc<EventList>>,
}

impl EventListState {
    /// The `i`th event kept, oldest first.
    fn nth_oldest(&self, i: usize, capacity: usize) -> Option<StoredEvent> {
        if i >= self.len {
            return None;
        }
        self.kept.as_slice().get(self.slot_of(i, capacity)).copied()
    }

    /// The ring slot of the `i`th event kept, for `i` below `capacity` and a head below it.
    fn slot_of(&self, i: usize, capacity: usize) -> usize {
        let slot = self.head + i;
        if slot >= capacity {
            slot - capacity
        } else {
            slot
        }
    }

    /// The index, oldest first, of the first event kept at frame `frame` or later: `len` when there
    /// is none.
    fn first_at_or_after(&self, frame: u64, capacity: usize) -> usize {
        let kept = self.kept.as_slice();
        let (mut low, mut high) = (0, self.len);
        while low < high {
            let middle = low + (high - low) / 2;
            match kept.get(self.slot_of(middle, capacity)) {
                Some(event) if event.frame < frame => low = middle + 1,
                _ => high = middle,
            }
        }
        low
    }

    /// Keeps an event as the newest; refused when the list is full.
    fn push(&mut self, event: StoredEvent, capacity: usize) -> bool {
        if self.len >= capacity {
            return false;
        }
        let slot = (self.head + self.len) % capacity;
        match self.kept.as_mut_slice().get_mut(slot) {
            Some(kept) => {
                *kept = event;
                self.len += 1;
                true
            }
            None => false,
        }
    }

    /// Lets the oldest event go.
    fn drop_oldest(&mut self, capacity: usize) {
        if self.len > 0 {
            self.head = (self.head + 1) % capacity;
            self.len -= 1;
        }
    }

    /// Keeps `event`. A full list lets its oldest event go when no delay of the line's length
    /// reaches it any more; otherwise the event is lost and counted.
    fn push_or_expire(&mut self, event: StoredEvent, limits: KeepLimits<'_>) {
        if self.push(event, limits.capacity) {
            return;
        }
        match self.nth_oldest(0, limits.capacity) {
            Some(oldest) if oldest.frame.saturating_add(limits.length) < limits.start => {
                self.drop_oldest(limits.capacity);
                self.push(event, limits.capacity);
            }
            _ => limits.lost.add(1),
        }
    }

    /// Lets go the events no delay of the horizon reaches any more at block `start`.
    fn drop_expired(&mut self, start: u64, capacity: usize) {
        while let Some(oldest) = self.nth_oldest(0, capacity) {
            if oldest.frame.saturating_add(self.horizon) >= start {
                break;
            }
            self.drop_oldest(capacity);
        }
    }
}

impl EventList {
    /// A list of `capacity` slots over `kept`, which is zeros and holds them, after `older`, for a
    /// line of `length` whose delays deliver the plans `wire_generations`.
    pub(crate) fn new(
        kept: Buffer<StoredEvent>,
        capacity: usize,
        older: Option<Arc<Self>>,
        length: usize,
        wire_generations: Box<[GenerationRange]>,
    ) -> Arc<Self> {
        let capacity = capacity.max(1);
        Arc::new(Self {
            capacity,
            length: length as u64,
            wire_generations,
            state: AtomicRefCell::new(EventListState {
                kept,
                head: 0,
                len: 0,
                horizon: 0,
                older,
            }),
        })
    }

    /// Gives `newer` the events and the horizon this list holds, after those of the lists before it
    /// that this one never took: a list whose instance was never adopted still links to the one
    /// before it, whose events are the ones in flight.
    fn pass_to_newer(
        &self,
        newer: &mut EventListState,
        limits: KeepLimits<'_>,
        wire_generations: &[GenerationRange],
    ) {
        let state = self.state.borrow();
        if let Some(older) = &state.older {
            older.pass_to_newer(newer, limits, wire_generations);
        }
        newer.horizon = newer.horizon.max(state.horizon);
        for i in 0..state.len {
            if let Some(kept) = state.nth_oldest(i, self.capacity)
                && is_delivered(wire_generations, Generation::new(kept.generation))
            {
                newer.push_or_expire(kept, limits);
            }
        }
    }

    /// Whether this list holds `needed` events.
    pub(crate) fn fits(&self, needed: usize) -> bool {
        self.capacity >= needed
    }

    /// Takes, at the adoption of its instance in the block at `start`, the horizon of the list it
    /// replaced and the events of it a delay of the instance delivers, before any delay reads or
    /// any feed writes. An event it cannot keep is counted in `lost`.
    ///
    /// An older list may hold events of a wire the graph dropped with its sink; those are not
    /// handed down, so they take no slot the line's own events need.
    pub(crate) fn adopt(&self, start: u64, lost: &SharedCounterWriter<u64>) {
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        state.horizon = state.horizon.max(self.length);
        if let Some(older) = state.older.take() {
            let limits = KeepLimits {
                start,
                length: self.length,
                capacity: self.capacity,
                lost,
            };
            older.pass_to_newer(state, limits, &self.wire_generations);
            // `LineStorage` keeps a clone of every replaced list, so dropping `older` never frees it.
        }
    }

    /// Feeds the events of the block at `start` that the plan of `generation` sent, for a line of
    /// `length`: events past the horizon go, and each event is kept. An event the list cannot keep
    /// is counted in `lost`.
    ///
    /// The list keeps every event its line's source sends, and the line is sized for the larger of
    /// that source's rate and the rates of the draining wires from it, which deliver only events of
    /// earlier plans.
    pub(crate) fn feed(
        &self,
        start: u64,
        generation: Generation,
        length: usize,
        events: &[Timed<Ump>],
        lost: &SharedCounterWriter<u64>,
    ) {
        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        let length = length as u64;
        let limits = KeepLimits {
            start,
            length,
            capacity: self.capacity,
            lost,
        };
        state.horizon = state.horizon.max(length);
        state.drop_expired(start, self.capacity);
        for event in events {
            let kept = StoredEvent {
                frame: start + event.offset.get() as u64,
                generation: generation.get(),
                event: event.value,
            };
            state.push_or_expire(kept, limits);
        }
    }

    /// Writes into `slots` the events of the plans in `generations` that a delay of `length` reads
    /// in the `frames` frames of the block at `start`, in order, and returns how many. An event
    /// past the slots is counted in `lost`.
    pub(crate) fn read(
        &self,
        start: u64,
        frames: usize,
        length: usize,
        generations: GenerationRange,
        slots: &mut [Timed<Ump>],
        lost: &SharedCounterWriter<u64>,
    ) -> usize {
        let state = self.state.borrow();
        let length = length as u64;
        let window = delivery_window(start, frames, length);
        let mut written = 0;
        let stored = state.kept.as_slice();
        // The kept frames never decrease, so the events before the window are skipped by search.
        let first = state.first_at_or_after(window.start, self.capacity);
        let mut slot = state.slot_of(first, self.capacity);
        for _ in first..state.len {
            let Some(&kept) = stored.get(slot) else {
                break;
            };
            slot += 1;
            if slot == self.capacity {
                slot = 0;
            }
            if kept.frame >= window.end {
                break;
            }
            if !generations.contains(Generation::new(kept.generation)) {
                continue;
            }
            let offset = delay_offset(kept.frame, length, start);
            match slots.get_mut(written) {
                Some(slot) => {
                    *slot = Timed {
                        offset,
                        value: kept.event,
                    };
                    written += 1;
                }
                None => lost.add(1),
            }
        }
        written
    }
}

/// The delay buffers of a graph, which outlive the instances that use them.
///
/// A *delay line* plays a signal some frames after it came in. The graph uses one where a wire must
/// be delayed to match a slower path. Keeping the lines apart from instances is what lets delayed
/// sound carry over when the graph changes.
///
/// Keep one beside your [`Memory`] and lend it to [`Instance::new`](crate::Instance::new). A buffer
/// that was replaced, or that no plan uses any more, waits until [`reclaim`](Self::reclaim) frees
/// it. The audio thread never frees one.
pub struct LineStorage<F: Float> {
    pub(crate) audio: LineSet<AudioLineSource, AudioRing<F>>,
    pub(crate) events: LineSet<Port<EventSource>, EventList>,
}

/// The lines of one instance, from [`LineStorage::snapshot`]. For `tutti-graph`, which goes back
/// to them when it replaces a commit.
#[doc(hidden)]
pub struct LineSnapshot<F: Float> {
    audio: BTreeMap<AudioLineSource, Arc<AudioRing<F>>>,
    events: BTreeMap<Port<EventSource>, Arc<EventList>>,
}

impl<F: Float> Clone for LineSnapshot<F> {
    fn clone(&self) -> Self {
        Self {
            audio: self.audio.clone(),
            events: self.events.clone(),
        }
    }
}

impl<F: Float> core::fmt::Debug for LineSnapshot<F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("LineSnapshot").finish_non_exhaustive()
    }
}

/// The lines of one signal: those of the last instance built, by source, and the ones it let go of
/// that wait for [`LineStorage::reclaim`].
pub(crate) struct LineSet<K, T> {
    live: BTreeMap<K, Arc<T>>,
    unused: Vec<Arc<T>>,
}

impl<K: Ord, T> LineSet<K, T> {
    const fn new() -> Self {
        Self {
            live: BTreeMap::new(),
            unused: Vec::new(),
        }
    }

    /// The line of `source`.
    pub(crate) fn get(&self, source: &K) -> Option<&Arc<T>> {
        self.live.get(source)
    }

    /// Releases every line.
    fn release_all(&mut self) {
        let live = std::mem::take(&mut self.live);
        self.unused.extend(live.into_values());
    }

    /// Replaces the lines with those of `before`, which were the lines before the instances
    /// built since.
    fn restore(&mut self, before: BTreeMap<K, Arc<T>>) {
        self.replace(before);
        // A line that is live again waits no more, or its two handles there and here would keep
        // each other from ever being freed.
        let live: BTreeSet<*const T> = self.live.values().map(Arc::as_ptr).collect();
        self.unused
            .retain(|line| !live.contains(&Arc::as_ptr(line)));
    }

    /// Replaces the lines with `live`, releasing every one `live` does not have as the same
    /// allocation.
    fn replace(&mut self, live: BTreeMap<K, Arc<T>>) {
        let replaced = std::mem::replace(&mut self.live, live);
        for (source, line) in replaced {
            if !self
                .live
                .get(&source)
                .is_some_and(|new| Arc::ptr_eq(new, &line))
            {
                self.unused.push(line);
            }
        }
    }

    /// Frees with `free` each unused line that nothing else points to, and keeps the rest unused.
    /// When `free` fails, the lines not yet visited stay unused and the error comes back.
    fn reclaim(
        &mut self,
        mut free: impl FnMut(T) -> Result<(), ForeignAllocation>,
    ) -> Result<(), ForeignAllocation> {
        let pending = std::mem::take(&mut self.unused);
        let mut pending = pending.into_iter();
        while let Some(line) = pending.next() {
            match Arc::try_unwrap(line) {
                Ok(line) => {
                    if let Err(error) = free(line) {
                        self.unused.extend(pending);
                        return Err(error);
                    }
                }
                Err(line) => self.unused.push(line),
            }
        }
        Ok(())
    }
}

impl<F: Float> core::fmt::Debug for LineStorage<F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("LineStorage")
            .field("lines", &self.len())
            .field("unused", &self.unused_len())
            .finish()
    }
}

impl<F: Float> Default for LineStorage<F> {
    fn default() -> Self {
        Self::new()
    }
}

impl<F: Float> LineStorage<F> {
    /// Creates an empty set of lines.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            audio: LineSet::new(),
            events: LineSet::new(),
        }
    }

    /// Returns the number of delay lines of the last instance built.
    #[must_use]
    pub fn len(&self) -> usize {
        self.audio.live.len() + self.events.live.len()
    }

    /// Returns `true` if the last instance built has no delay line.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns the number of buffers that are no longer used but not yet freed.
    #[must_use]
    pub fn unused_len(&self) -> usize {
        self.audio.unused.len() + self.events.unused.len()
    }

    /// Frees to `memory` every unused buffer that nothing reads any more.
    ///
    /// A buffer is still read while an instance holds it, or while a newer buffer reads old frames
    /// from it.
    ///
    /// # Errors
    ///
    /// Returns [`ForeignAllocation`] if `memory` is not the one the buffers came from. Those not
    /// yet freed stay unused.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_memory::Memory;
    /// use tutti_graph_render::LineStorage;
    ///
    /// let mut lines = LineStorage::<f32>::new();
    /// lines.release_all(); // Nothing to release yet.
    /// lines.reclaim(&mut Memory::new())?;
    /// assert_eq!(lines.unused_len(), 0);
    /// # Ok::<(), tutti_graph_memory::ForeignAllocation>(())
    /// ```
    pub fn reclaim(&mut self, memory: &mut Memory) -> Result<(), ForeignAllocation> {
        self.audio
            .reclaim(|ring| memory.free(ring.state.into_inner().data.into_allocation()))?;
        self.events
            .reclaim(|list| memory.free(list.state.into_inner().kept.into_allocation()))
    }

    /// Marks every line unused, so that [`reclaim`](Self::reclaim) frees each once no instance
    /// holds it.
    pub fn release_all(&mut self) {
        self.audio.release_all();
        self.events.release_all();
    }

    /// Returns the lines of the last instance built, to go back to with
    /// [`restore`](Self::restore) if the instance built next is never taken.
    #[doc(hidden)]
    #[must_use]
    pub fn snapshot(&self) -> LineSnapshot<F> {
        LineSnapshot {
            audio: self.audio.live.clone(),
            events: self.events.live.clone(),
        }
    }

    /// Makes the lines of `before` those of the last instance again, and releases the others.
    #[doc(hidden)]
    pub fn restore(&mut self, before: LineSnapshot<F>) {
        self.audio.restore(before.audio);
        self.events.restore(before.events);
    }

    /// Replaces the lines with `audio` and `events`, releasing every one they no longer hold.
    pub(crate) fn replace(
        &mut self,
        audio: BTreeMap<AudioLineSource, Arc<AudioRing<F>>>,
        events: BTreeMap<Port<EventSource>, Arc<EventList>>,
    ) {
        self.audio.replace(audio);
        self.events.replace(events);
    }
}

/// Whether a delay of `wire_generations` delivers an event the plan of `generation` fed.
fn is_delivered(wire_generations: &[GenerationRange], generation: Generation) -> bool {
    wire_generations
        .iter()
        .any(|generations| generations.contains(generation))
}

/// The frames at which the events a delay of `length` frames reads in the block of `frames` frames
/// at `start` were fed: each leaves the line `length` frames later.
fn delivery_window(start: u64, frames: usize, length: u64) -> std::ops::Range<u64> {
    start.saturating_sub(length)..(start + frames as u64).saturating_sub(length)
}

/// The offset in the block at `start` of an event fed at `frame`, which a delay of `length` frames
/// delivers.
fn delay_offset(frame: u64, length: u64, start: u64) -> Samples {
    Samples::new((frame + length - start) as usize)
}
