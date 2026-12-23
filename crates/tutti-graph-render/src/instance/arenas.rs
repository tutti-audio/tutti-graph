//! [`Arenas`]: the memory of an instance's values. What a block does in it is in `run`.

use crate::value::Flags;
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_memory::{Memory, Region, SharedBuffer};
use tutti_ump::Ump;

/// The value memory of an instance, which the regions and cells of its operations and outputs
/// index into: they are built together and never change.
pub(crate) struct Arenas<F: Float> {
    /// The audio values, cut at their boundaries, and the silence buffer after them.
    pub(crate) audio: SharedBuffer<F>,
    /// The event values, cut at their boundaries.
    pub(crate) events: SharedBuffer<Timed<Ump>>,
    /// The silence buffer in `audio`: whole planes of the largest block, never written.
    pub(crate) silence: Region,
    /// The silent flag of each audio value and the event count of each event value.
    pub(crate) flags: Flags,
    /// The frames of the largest block: the length of every plane of a value.
    pub(crate) block: usize,
}

impl<F: Float> Arenas<F> {
    /// Whether both ranges are `memory`'s.
    pub(super) fn is_in(&self, memory: &Memory) -> bool {
        memory.owns(self.audio.allocation()) && memory.owns(self.events.allocation())
    }

    /// Gives both ranges back to `memory`, which [`is_in`](Self::is_in) answered for.
    pub(super) fn free(self, memory: &mut Memory) {
        let audio = memory.free(self.audio.into_buffer().into_allocation());
        let events = memory.free(self.events.into_buffer().into_allocation());
        debug_assert!(
            audio.is_ok() && events.is_ok(),
            "both ranges are this memory's"
        );
    }
}
