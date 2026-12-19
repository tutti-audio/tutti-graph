//! The delay lines of an instance: whether each keeps the ring or list of the instance before it or
//! grows a new one, and the built lines.

use super::{BuildError, array_layout, checked_product, expect_verified};
use crate::line::{AudioRing, EventList, LineStorage, StoredEvent};
use core::alloc::Layout;
use std::collections::BTreeMap;
use std::sync::Arc;
use tutti_buffers::{ChannelCount, Float};
use tutti_graph_memory::Allocation;
use tutti_graph_node::EventSource;
use tutti_graph_spec::{AudioLineSource, Draft, GenerationRange, Operation, Plan, Port};

/// A delay line's ring or list, and the line's length in frames.
pub(super) struct LineRef<T> {
    pub(super) shared: Arc<T>,
    pub(super) length: usize,
}

impl<T> Clone for LineRef<T> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            length: self.length,
        }
    }
}

/// What a line of a new plan takes: the ring or list of the instance before it as it is, or a new
/// one after it.
pub(super) enum LinePlan<T> {
    Keep(Arc<T>),
    Grow {
        /// Frames of a ring, slots of a list.
        capacity: usize,
        /// The ring or list this one reads from or takes events from, if the line had one.
        older: Option<Arc<T>>,
    },
}

impl<T> LinePlan<T> {
    /// The capacity of the line to build, or `None` for a line kept as it is.
    pub(super) const fn grown_capacity(&self) -> Option<usize> {
        match self {
            Self::Keep(_) => None,
            Self::Grow { capacity, .. } => Some(*capacity),
        }
    }
}

pub(super) struct AudioLinePlan<F: Float> {
    source: AudioLineSource,
    length: usize,
    channels: ChannelCount,
    plan: LinePlan<AudioRing<F>>,
}

pub(super) struct EventLinePlan {
    source: Port<EventSource>,
    length: usize,
    plan: LinePlan<EventList>,
}

/// The built delay lines of a plan.
pub(super) struct Lines<F: Float> {
    pub(super) audio: BTreeMap<AudioLineSource, LineRef<AudioRing<F>>>,
    pub(super) events: BTreeMap<Port<EventSource>, LineRef<EventList>>,
}

impl<F: Float> Lines<F> {
    pub(super) fn event_lists(&self) -> Box<[Arc<EventList>]> {
        self.events
            .values()
            .map(|line| Arc::clone(&line.shared))
            .collect()
    }

    /// Makes these the lines of `storage`, which releases the lines they replace.
    pub(super) fn store_in(self, storage: &mut LineStorage<F>) {
        storage.replace(
            self.audio
                .into_iter()
                .map(|(source, line)| (source, line.shared))
                .collect(),
            self.events
                .into_iter()
                .map(|(source, line)| (source, line.shared))
                .collect(),
        );
    }
}

/// For each delay line of a plan, whether it keeps the ring or list of the instance before it or
/// grows a new one.
///
/// [`layouts`](Self::layouts) and [`materialise`](Self::materialise) visit the grown lines in the
/// same order, audio first: the `n`th range taken for the layouts is the `n`th grown line's.
pub(super) struct LinePlans<F: Float> {
    audio: Vec<AudioLinePlan<F>>,
    events: Vec<EventLinePlan>,
}

impl<F: Float> LinePlans<F> {
    pub(super) fn new(
        plan: &Plan,
        stored: &LineStorage<F>,
        block: usize,
    ) -> Result<Self, BuildError> {
        let audio = plan
            .audio_lines()
            .iter()
            .map(|line| {
                let length = line.length.get();
                let existing = stored.audio.get(&line.source);
                Ok(AudioLinePlan {
                    source: line.source,
                    length,
                    channels: line.size,
                    plan: plan_ring(line.size, length, block, existing)?,
                })
            })
            .collect::<Result<_, BuildError>>()?;
        let events = plan
            .event_lines()
            .iter()
            .map(|line| {
                let length = line.length.get();
                let rate =
                    usize::try_from(line.size.get()).map_err(|_| BuildError::TooLarge(None))?;
                Ok(EventLinePlan {
                    source: line.source,
                    length,
                    plan: plan_list(rate, length, block, stored.events.get(&line.source))?,
                })
            })
            .collect::<Result<_, BuildError>>()?;
        Ok(Self { audio, events })
    }

    /// The layout of each ring and list to grow, audio first.
    pub(super) fn layouts(&self) -> Result<Vec<Layout>, BuildError> {
        let rings = self.audio.iter().filter_map(|line| {
            let capacity = line.plan.grown_capacity()?;
            Some(
                checked_product(line.channels.count(), capacity)
                    .and_then(|samples| array_layout::<F>(samples.max(1))),
            )
        });
        let lists = self.events.iter().filter_map(|line| {
            let capacity = line.plan.grown_capacity()?;
            Some(array_layout::<StoredEvent>(capacity.max(1)))
        });
        rings.chain(lists).collect()
    }

    /// Builds the lines: a kept one as it is, a grown one over the next of `ranges`, which holds
    /// the ranges [`layouts`](Self::layouts) asked for, in its order.
    pub(super) fn materialise(
        self,
        draft: &Draft,
        ranges: &mut impl Iterator<Item = Allocation>,
    ) -> Lines<F> {
        let audio = self
            .audio
            .into_iter()
            .map(|line| {
                let shared = match line.plan {
                    LinePlan::Keep(ring) => ring,
                    LinePlan::Grow { capacity, older } => {
                        let samples = (line.channels.count() * capacity).max(1);
                        let data = expect_verified(
                            expect_verified(ranges.next())
                                .into_buffer::<F>(samples)
                                .ok(),
                        );
                        AudioRing::new(data, line.channels, capacity, older)
                    }
                };
                (
                    line.source,
                    LineRef {
                        shared,
                        length: line.length,
                    },
                )
            })
            .collect();
        let by_line = generations_by_line(draft);
        let events = self
            .events
            .into_iter()
            .map(|line| {
                let shared = match line.plan {
                    LinePlan::Keep(list) => list,
                    LinePlan::Grow { capacity, older } => {
                        let kept = expect_verified(
                            expect_verified(ranges.next())
                                .into_buffer::<StoredEvent>(capacity.max(1))
                                .ok(),
                        );
                        let generations = by_line.get(&line.source).cloned().unwrap_or_default();
                        EventList::new(
                            kept,
                            capacity,
                            older,
                            line.length,
                            generations.into_boxed_slice(),
                        )
                    }
                };
                (
                    line.source,
                    LineRef {
                        shared,
                        length: line.length,
                    },
                )
            })
            .collect();
        Lines { audio, events }
    }
}

/// The ring of an audio line of `length` frames and `channels`: the existing one if it is wide and
/// long enough, else a new one that reads the older frames from the existing one when the widths
/// are equal.
///
/// A ring holds the line's length plus the block being fed, so a delay that reaches back `length`
/// frames never reads a slot the feed is overwriting.
pub(super) fn plan_ring<F: Float>(
    channels: ChannelCount,
    length: usize,
    block: usize,
    existing: Option<&Arc<AudioRing<F>>>,
) -> Result<LinePlan<AudioRing<F>>, BuildError> {
    if let Some(ring) = existing.filter(|ring| ring.fits(channels, length, block)) {
        return Ok(LinePlan::Keep(Arc::clone(ring)));
    }
    let capacity = length
        .checked_add(block)
        .ok_or(BuildError::TooLarge(None))?;
    // Frames are shared only between rings of an equal width.
    let older = existing.filter(|ring| ring.fits(channels, 0, 0));
    Ok(LinePlan::Grow {
        capacity,
        older: older.map(Arc::clone),
    })
}

/// The list of an event line of `length` frames from a source that pushes at most `rate` events a
/// block: the existing one if it is large enough, else a new one that takes the events of the
/// existing one.
///
/// A list holds the events of every block the line spans plus the block being fed, at `rate` events
/// each.
pub(super) fn plan_list(
    rate: usize,
    length: usize,
    block: usize,
    existing: Option<&Arc<EventList>>,
) -> Result<LinePlan<EventList>, BuildError> {
    let capacity = checked_product(rate, length.div_ceil(block) + 1)?;
    if let Some(list) = existing.filter(|list| list.fits(capacity)) {
        return Ok(LinePlan::Keep(Arc::clone(list)));
    }
    Ok(LinePlan::Grow {
        capacity,
        older: existing.map(Arc::clone),
    })
}

/// For each event line, the plans whose events the delays reading it deliver: a grown list takes
/// only those events of the list it replaces.
pub(super) fn generations_by_line(
    draft: &Draft,
) -> BTreeMap<Port<EventSource>, Vec<GenerationRange>> {
    let mut by_line: BTreeMap<Port<EventSource>, Vec<GenerationRange>> = BTreeMap::new();
    for (_, operation) in draft.tasks.operations() {
        if let Operation::DelayEvents(delay) = operation {
            by_line
                .entry(delay.line)
                .or_default()
                .push(delay.generations);
        }
    }
    by_line
}
