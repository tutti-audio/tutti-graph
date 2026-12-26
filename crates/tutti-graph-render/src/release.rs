//! What [`Processor::release`](tutti_graph_node::Processor::release) writes, delivered to the
//! wires a commit removes and to no others.
//!
//! A node writes into a buffer of its port in the last block of the instance it was wired in. A
//! sink whose wire has a delay shorter than the block reads that buffer in the same block, through
//! an edge of the plan. What leaves a longer delay later waits in the wire's queue, which every
//! later instance holds while the wire drains.

use std::sync::Arc;

use atomic_refcell::{AtomicRefCell, AtomicRefMut};
use tutti_buffers::MaxBlock;
use tutti_events::Timed;
use tutti_graph_node::{EventOutput, EventPortState, EventSink, FixedRate, PortIndex, Rate};
use tutti_graph_node::{RateLimiter, RingTooLarge};
use tutti_graph_spec::{NodeKey, Port};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

/// The events still on their way down one removed wire.
///
/// A clone is the same queue: every instance built while the wire empties holds one.
#[derive(Clone, Debug)]
pub struct ReleaseQueue(Arc<AtomicRefCell<Queue>>);

#[derive(Debug)]
struct Queue {
    events: Box<[(u64, Ump)]>,
    head: usize,
    len: usize,
}

impl ReleaseQueue {
    /// Creates an empty queue with room for the `releases` of one call.
    ///
    /// # Examples
    ///
    /// A clone is the same queue, and another queue is not:
    ///
    /// ```
    /// use tutti_graph_node::FixedRate;
    /// use tutti_graph_render::ReleaseQueue;
    ///
    /// let room = FixedRate::new(16).unwrap();
    /// let queue = ReleaseQueue::new(room);
    /// assert!(queue.is_same(&queue.clone()));
    /// assert!(!queue.is_same(&ReleaseQueue::new(room)));
    /// ```
    #[must_use]
    pub fn new(releases: FixedRate) -> Self {
        let room = usize::try_from(releases.get()).unwrap_or(usize::MAX);
        Self(Arc::new(AtomicRefCell::new(Queue {
            events: vec![(0, Ump::default()); room].into_boxed_slice(),
            head: 0,
            len: 0,
        })))
    }

    /// Returns `true` if `other` is this same queue.
    ///
    /// See [`new`](Self::new) for an example.
    #[must_use]
    pub fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    fn push(&self, frame: u64, event: Ump) {
        let mut queue = self.0.borrow_mut();
        let len = queue.len;
        if let Some(slot) = queue.events.get_mut(len) {
            *slot = (frame, event);
            queue.len += 1;
        }
    }

    /// Whether an event arrives before the frame `end`.
    fn is_due(&self, end: u64) -> bool {
        let queue = self.0.borrow();
        queue.head < queue.len && queue.events.get(queue.head).is_some_and(|e| e.0 < end)
    }

    /// Takes the next event that arrives before the frame `end`.
    fn pop_due(&self, end: u64) -> Option<(u64, Ump)> {
        let mut queue = self.0.borrow_mut();
        if queue.head >= queue.len {
            return None;
        }
        let next = queue.events.get(queue.head).copied()?;
        (next.0 < end).then(|| {
            queue.head += 1;
            next
        })
    }
}

/// An event wire that a commit removed, whose last events an instance delivers.
///
/// Give these to [`Instance::set_releases`](crate::Instance::set_releases).
#[derive(Debug)]
pub struct Release {
    /// The input the wire ended at.
    pub sink: Port<EventSink>,
    /// The wire's delay, which lines it up with slower paths.
    pub delay: Samples,
    /// The output that writes the last events, in one more block of the old instance. `None` once
    /// that block is past, when the wire only empties.
    pub source: Option<ReleaseSource>,
    /// The events still to arrive.
    pub queue: ReleaseQueue,
    /// The room the input needs in one block: its usual events and this wire's last ones.
    pub room: Rate,
}

/// The event output that a removed wire left, on a node that stays.
#[derive(Clone, Copy, Debug)]
pub struct ReleaseSource {
    /// The event output.
    pub port: Port<EventOutput>,
    /// The room the node asked for
    /// ([`Declaration::set_final_call`](tutti_graph_node::Declaration::set_final_call)).
    pub releases: FixedRate,
}

/// A sink port: its node, whether it is in place and its position among the ports of its kind.
pub(crate) type SinkKey = (NodeKey, bool, usize);

/// The releases of an instance.
#[derive(Debug, Default)]
pub(crate) struct Releases {
    /// Sorted by port.
    pub(crate) sources: Box<[Source]>,
    /// Sorted by sink.
    wires: Box<[WireRelease]>,
    /// The list a plain event input reads with its releases, for each sink, sorted by sink.
    scratch: Box<[(SinkKey, AtomicRefCell<Box<[Timed<Ump>]>>)]>,
}

/// An event output that releases, and what its node wrote.
#[derive(Debug)]
pub(crate) struct Source {
    pub(crate) port: Port<EventOutput>,
    pub(crate) buffer: AtomicRefCell<SourceBuffer>,
}

#[derive(Debug)]
pub(crate) struct SourceBuffer {
    pub(crate) slots: Box<[Timed<Ump>]>,
    /// The count of events in `slots` and the rate of the releases.
    pub(crate) port: EventPortState,
}

#[derive(Debug)]
struct WireRelease {
    sink: SinkKey,
    delay: Samples,
    /// The position of the source in [`Releases::sources`].
    source: Option<usize>,
    queue: ReleaseQueue,
}

fn sink_key(sink: Port<EventSink>) -> SinkKey {
    match sink.index {
        EventSink::Input(port) => (sink.node, false, port.position()),
        EventSink::InPlace(port) => (sink.node, true, port.position()),
    }
}

impl Releases {
    pub(crate) fn new(releases: Vec<Release>, block: MaxBlock) -> Result<Self, RingTooLarge> {
        let mut sources: Vec<(Port<EventOutput>, FixedRate)> = releases
            .iter()
            .filter_map(|release| release.source)
            .map(|source| (source.port, source.releases))
            .collect();
        sources.sort_unstable_by_key(|&(port, _)| port);
        sources.dedup_by_key(|&mut (port, _)| port);
        let sources = sources
            .into_iter()
            .map(|(port, releases)| {
                let rate = Rate::from(releases);
                let room = usize::try_from(releases.get()).unwrap_or(usize::MAX);
                let limiter = RateLimiter::with_capacity(rate, rate, block)?;
                Ok(Source {
                    port,
                    buffer: AtomicRefCell::new(SourceBuffer {
                        slots: silent_events(room),
                        port: EventPortState::new(limiter),
                    }),
                })
            })
            .collect::<Result<Box<[_]>, RingTooLarge>>()?;
        let mut rooms: Vec<(SinkKey, u64)> = releases
            .iter()
            .map(|release| (sink_key(release.sink), release.room.get()))
            .collect();
        rooms.sort_unstable_by_key(|&(sink, _)| sink);
        rooms.dedup_by(|next, kept| {
            let same = next.0 == kept.0;
            if same {
                kept.1 = kept.1.saturating_add(next.1);
            }
            same
        });
        let scratch = rooms
            .into_iter()
            .map(|(sink, room)| {
                let room = usize::try_from(room).unwrap_or(usize::MAX);
                (sink, AtomicRefCell::new(silent_events(room)))
            })
            .collect();
        let mut wires: Vec<WireRelease> = releases
            .into_iter()
            .map(|release| WireRelease {
                sink: sink_key(release.sink),
                delay: release.delay,
                source: release.source.and_then(|source| {
                    sources
                        .binary_search_by_key(&source.port, |source| source.port)
                        .ok()
                }),
                queue: release.queue,
            })
            .collect();
        // Stable: the wires into one sink keep the order the graph gave them.
        wires.sort_by_key(|wire| wire.sink);
        Ok(Self {
            sources,
            wires: wires.into_boxed_slice(),
            scratch,
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.wires.is_empty()
    }

    /// The sources of the node `key`.
    pub(crate) fn sources_of(&self, key: NodeKey) -> &[Source] {
        let start = self.sources.partition_point(|s| s.port.node < key);
        let end = self.sources.partition_point(|s| s.port.node <= key);
        self.sources.get(start..end).unwrap_or_default()
    }

    fn wires_to(&self, sink: SinkKey) -> &[WireRelease] {
        let start = self.wires.partition_point(|wire| wire.sink < sink);
        let end = self.wires.partition_point(|wire| wire.sink <= sink);
        self.wires.get(start..end).unwrap_or_default()
    }

    /// The list `sink` reads with its releases, if a wire of these releases ends there.
    pub(crate) fn scratch(&self, sink: SinkKey) -> Option<AtomicRefMut<'_, Box<[Timed<Ump>]>>> {
        let at = self.scratch.binary_search_by_key(&sink, |s| s.0).ok()?;
        self.scratch.get(at).map(|(_, slots)| slots.borrow_mut())
    }

    /// Whether a queue of `sink` has an event for the block of `frames` frames at `start`.
    pub(crate) fn has_queued(&self, sink: SinkKey, start: Frame, frames: Samples) -> bool {
        let end = start.get().saturating_add(frames.get() as u64);
        self.wires_to(sink)
            .iter()
            .any(|wire| wire.queue.is_due(end))
    }

    /// Whether a source wrote an event that arrives at `sink` within its own block of `frames`
    /// frames. A buffer is read only where the delay is shorter than the block, which is where the
    /// plan orders the sink after the source.
    pub(crate) fn has_written(&self, sink: SinkKey, frames: Samples) -> bool {
        self.wires_to(sink).iter().any(|wire| {
            self.within(wire, frames).is_some_and(|(source, limit)| {
                let buffer = source.buffer.borrow();
                buffer
                    .slots
                    .first()
                    .filter(|_| !buffer.port.is_empty())
                    .is_some_and(|event| event.offset.get() < limit)
            })
        })
    }

    /// The source of `wire` and the offsets of it that arrive within a block of `frames` frames.
    fn within(&self, wire: &WireRelease, frames: Samples) -> Option<(&Source, usize)> {
        let limit = frames.get().checked_sub(wire.delay.get())?;
        let source = self.sources.get(wire.source?)?;
        (limit > 0).then_some((source, limit))
    }

    /// Adds to the `len` sorted events of `slots` those of the queues of `sink` that arrive in the
    /// block of `frames` frames at `start`, each after the events at its offset, and returns the
    /// new count.
    pub(crate) fn merge_queued(
        &self,
        sink: SinkKey,
        slots: &mut [Timed<Ump>],
        mut len: usize,
        start: Frame,
        frames: Samples,
    ) -> usize {
        let end = start.get().saturating_add(frames.get() as u64);
        for wire in self.wires_to(sink) {
            while let Some((frame, value)) = wire.queue.pop_due(end) {
                let offset = frame.saturating_sub(start.get());
                let offset = Samples::new(usize::try_from(offset).unwrap_or_default());
                len = insert(slots, len, Timed { offset, value });
            }
        }
        len
    }

    /// As [`merge_queued`](Self::merge_queued), for the events the sources wrote in this block.
    pub(crate) fn merge_written(
        &self,
        sink: SinkKey,
        slots: &mut [Timed<Ump>],
        mut len: usize,
        frames: Samples,
    ) -> usize {
        for wire in self.wires_to(sink) {
            let Some((source, limit)) = self.within(wire, frames) else {
                continue;
            };
            let buffer = source.buffer.borrow();
            let written = buffer.slots.get(..buffer.port.len()).unwrap_or_default();
            for event in written.iter().filter(|event| event.offset.get() < limit) {
                let offset = Samples::new(event.offset.get() + wire.delay.get());
                len = insert(
                    slots,
                    len,
                    Timed {
                        offset,
                        value: event.value,
                    },
                );
            }
        }
        len
    }

    /// Queues what the sources wrote in the block of `frames` frames at `start` and that arrives
    /// after it. Every task of the block is done.
    pub(crate) fn carry(&self, start: Frame, frames: Samples) {
        for wire in &self.wires {
            let Some(source) = wire.source.and_then(|at| self.sources.get(at)) else {
                continue;
            };
            let buffer = source.buffer.borrow();
            let written = buffer.slots.get(..buffer.port.len()).unwrap_or_default();
            for event in written {
                let arrives = event.offset.get().saturating_add(wire.delay.get());
                if arrives >= frames.get() {
                    wire.queue
                        .push(start.get().saturating_add(arrives as u64), event.value);
                }
            }
        }
    }
}

/// Inserts `event` after every event of the first `len` of `slots` at or before its offset, and
/// returns the new count; a full list keeps what it has.
fn insert(slots: &mut [Timed<Ump>], len: usize, event: Timed<Ump>) -> usize {
    if len >= slots.len() {
        return len;
    }
    let stored = slots.get(..len).unwrap_or_default();
    let at = stored.partition_point(|e| e.offset <= event.offset);
    slots.copy_within(at..len, at + 1);
    if let Some(slot) = slots.get_mut(at) {
        *slot = event;
    }
    len + 1
}

fn silent_events(room: usize) -> Box<[Timed<Ump>]> {
    vec![
        Timed {
            offset: Samples::ZERO,
            value: Ump::default(),
        };
        room
    ]
    .into_boxed_slice()
}
