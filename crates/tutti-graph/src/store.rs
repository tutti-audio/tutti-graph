//! [`Store`]: the memory of the graph's instances and the delay lines they share.

use std::collections::BTreeMap;
use tutti_buffers::Float;
use tutti_graph_memory::Memory;
use tutti_graph_render::{BuildError, Control, Instance, LineStorage, NodeHandle};
use tutti_graph_spec::{NodeKey, Plan};
use tutti_rt_seqlock::Generation;

/// The memory every instance is built in, and the lines, which are freed only into the memory
/// that made them.
pub(crate) struct Store<F: Float> {
    memory: Memory,
    lines: LineStorage<F>,
}

impl<F: Float> Store<F> {
    pub(crate) const fn new(memory: Memory) -> Self {
        Self {
            memory,
            lines: LineStorage::new(),
        }
    }

    pub(crate) const fn memory(&self) -> &Memory {
        &self.memory
    }

    /// Frees the lines nothing reads any more, and the arenas nothing points into.
    pub(crate) fn reclaim(&mut self) {
        // A line is given back only by the memory that made it, which is this one.
        let _ = self.lines.reclaim(&mut self.memory);
        self.memory.shrink_to_fit();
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
