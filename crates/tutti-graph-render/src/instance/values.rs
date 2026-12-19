//! The memory of an instance's values: the sizes of the arenas and the resolution of a value id.

use super::{BuildError, array_layout, checked_product, expect_verified};
use crate::value::{AudioIn, AudioValue, EventIn, EventValue};
use core::alloc::Layout;
use core::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use tutti_events::Timed;
use tutti_graph_memory::{Region, SharedBuffer};
use tutti_graph_spec::{AudioSignal, EventSignal, Input, Plan, Program, Storage, ValueId};
use tutti_ump::Ump;

/// The lengths of the two arenas and the place of the silence buffer in the audio one.
pub(super) struct ArenaSizes {
    /// The audio arena in samples: the values' planes, then the silence buffer.
    pub(super) audio_len: usize,
    /// The silence buffer's samples in the audio arena.
    pub(super) silence: Range<usize>,
    /// The event arena in slots.
    pub(super) event_len: usize,
}

impl ArenaSizes {
    pub(super) fn new(plan: &Plan, block: usize) -> Result<Self, BuildError> {
        let storage = &plan.draft().storage;
        let values_len = checked_product(storage.audio.len as usize, block)?;
        let silence_len = checked_product(plan.silence_width().count(), block)?;
        let audio_len = values_len
            .checked_add(silence_len)
            .ok_or(BuildError::TooLarge(None))?;
        Ok(Self {
            audio_len,
            silence: values_len..audio_len,
            event_len: storage.events.len as usize,
        })
    }

    pub(super) fn audio_layout<F>(&self) -> Result<Layout, BuildError> {
        array_layout::<F>(self.audio_len.max(1))
    }

    pub(super) fn event_layout(&self) -> Result<Layout, BuildError> {
        array_layout::<Timed<Ump>>(self.event_len.max(1))
    }
}

/// Resolves value ids to their memory and cells. One cell belongs to each value, so the records of
/// every operation that touches a value share it.
pub(super) struct Values<'a> {
    program: &'a Program,
    storage: &'a Storage,
    block: usize,
    audio_silent: Vec<Arc<AtomicBool>>,
    event_lens: Vec<Arc<AtomicUsize>>,
    /// The region of each audio value in the audio arena, once [`place`](Self::place) has found them.
    audio_regions: Vec<Region>,
    /// The region of each event value in the event arena.
    event_regions: Vec<Region>,
}

#[allow(
    clippy::indexing_slicing,
    reason = "a verified plan's value ids are in range of the tables built from it"
)]
impl<'a> Values<'a> {
    pub(super) fn new(program: &'a Program, storage: &'a Storage, block: usize) -> Self {
        Self {
            program,
            storage,
            block,
            audio_silent: (0..program.audio.len())
                .map(|_| Arc::new(AtomicBool::new(false)))
                .collect(),
            event_lens: (0..program.events.len())
                .map(|_| Arc::new(AtomicUsize::new(0)))
                .collect(),
            audio_regions: Vec::new(),
            event_regions: Vec::new(),
        }
    }

    /// Resolves the region of every value in the arenas cut at [`audio_boundaries`] and
    /// [`event_boundaries`], once, so that no operation looks a piece up.
    ///
    /// [`audio_boundaries`]: Self::audio_boundaries
    /// [`event_boundaries`]: Self::event_boundaries
    pub(super) fn place<F: tutti_buffers::Float>(
        &mut self,
        audio: &SharedBuffer<F>,
        events: &SharedBuffer<Timed<Ump>>,
    ) {
        self.audio_regions = (0..self.program.audio.len())
            .map(|index| audio.region(self.audio_range(ValueId::new(index as u32))))
            .collect();
        self.event_regions = (0..self.program.events.len())
            .map(|index| events.region(self.event_range(ValueId::new(index as u32))))
            .collect();
    }

    /// The samples of an audio value: whole planes of the largest block.
    pub(super) fn audio_range(&self, id: ValueId<AudioSignal>) -> Range<usize> {
        let start = self.storage.audio.offsets[id.get() as usize] as usize * self.block;
        let channels = expect_verified(self.program.audio.get(id));
        start..start + channels.count() * self.block
    }

    /// The slots of an event value.
    pub(super) fn event_range(&self, id: ValueId<EventSignal>) -> Range<usize> {
        let start = self.storage.events.offsets[id.get() as usize] as usize;
        let rate = expect_verified(self.program.events.get(id));
        start..start + expect_verified(usize::try_from(rate.get()).ok())
    }

    pub(super) fn audio(&self, id: ValueId<AudioSignal>) -> AudioValue {
        AudioValue {
            region: self.audio_regions[id.get() as usize].clone(),
            channels: expect_verified(self.program.audio.get(id)),
            silent: Arc::clone(&self.audio_silent[id.get() as usize]),
        }
    }

    pub(super) fn events(&self, id: ValueId<EventSignal>) -> EventValue {
        EventValue {
            slots: self.event_regions[id.get() as usize].clone(),
            len: Arc::clone(&self.event_lens[id.get() as usize]),
        }
    }

    pub(super) fn audio_read(&self, input: Input<AudioSignal>) -> AudioIn {
        match input {
            Input::Value(id) => AudioIn::Value(self.audio(id)),
            Input::Silence(channels) => AudioIn::Silence(channels),
        }
    }

    pub(super) fn event_read(&self, input: Input<EventSignal>) -> EventIn {
        match input {
            Input::Value(id) => EventIn::Value(self.events(id)),
            Input::Silence(()) => EventIn::Silence,
        }
    }

    /// The start and end of every audio value and of the silence buffer, which cut the audio arena
    /// into the pieces the operations borrow.
    pub(super) fn audio_boundaries(
        &self,
        silence: &Range<usize>,
    ) -> impl Iterator<Item = usize> + '_ {
        let (start, end) = (silence.start, silence.end);
        (0..self.program.audio.len())
            .flat_map(|index| {
                let range = self.audio_range(ValueId::new(index as u32));
                [range.start, range.end]
            })
            .chain([start, end])
    }

    /// The start and end of every event value, which cut the event arena.
    pub(super) fn event_boundaries(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.program.events.len()).flat_map(|index| {
            let range = self.event_range(ValueId::new(index as u32));
            [range.start, range.end]
        })
    }
}
