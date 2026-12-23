//! [`Store`]: the memory of the graph's instances and the delay lines they share.

use std::collections::BTreeMap;
use tutti_buffers::Float;
use tutti_graph_memory::{AllocError, CapacityError, Memory};
use tutti_graph_render::{BuildError, Control, Instance, LineStorage, NodeHandle};
use tutti_graph_spec::{NodeKey, Plan};
use tutti_rt_seqlock::Generation;

/// The memory a builder is asked to make.
#[derive(Default)]
pub(crate) struct MemorySettings {
    /// The bytes to make up front, which the memory never shrinks below.
    pub(crate) capacity: usize,
    /// The bytes the memory never grows past.
    pub(crate) limit: Option<usize>,
}

impl MemorySettings {
    /// The memory of these settings.
    pub(crate) fn make(&self) -> Result<Memory, CapacityError> {
        let mut memory = if self.capacity == 0 {
            Memory::new()
        } else {
            Memory::with_capacity(self.capacity)?
        };
        memory.set_limit(self.limit);
        Ok(memory)
    }
}

/// The memory every instance is built in, and the lines, which are freed only into the memory
/// that made them.
pub(crate) struct Store<F: Float> {
    memory: Memory,
    /// The bytes the memory never shrinks below.
    capacity: usize,
    lines: LineStorage<F>,
}

impl<F: Float> Store<F> {
    pub(crate) fn new(memory: Memory, capacity: usize) -> Self {
        Self {
            memory,
            capacity,
            lines: LineStorage::new(),
        }
    }

    pub(crate) const fn memory(&self) -> &Memory {
        &self.memory
    }

    /// Adds room for at least `bytes` more in one range.
    pub(crate) fn reserve(&mut self, bytes: usize) -> Result<(), AllocError> {
        self.memory.try_reserve_range(bytes)
    }

    /// Frees the lines nothing reads any more and, past the capacity, the arenas nothing points
    /// into.
    pub(crate) fn reclaim(&mut self) {
        // A line is given back only by the memory that made it, which is this one.
        let _ = self.lines.reclaim(&mut self.memory);
        self.memory.shrink_to(self.capacity);
    }

    /// Frees an instance built here.
    pub(crate) fn free(&mut self, instance: Instance<F>) {
        // Every instance was made in this memory, so it frees there.
        let _ = instance.free(&mut self.memory);
    }

    /// The instance of `plan` in this memory, over the lines of the instances before it, for the
    /// renderer of `control`.
    pub(crate) fn build(
        &mut self,
        plan: Plan,
        control: &Control<F>,
        nodes: &BTreeMap<NodeKey, NodeHandle<F>>,
        generation: Generation,
    ) -> Result<Instance<F>, BuildError> {
        Instance::new(
            plan,
            control,
            nodes,
            &mut self.lines,
            &mut self.memory,
            generation,
        )
    }
}
