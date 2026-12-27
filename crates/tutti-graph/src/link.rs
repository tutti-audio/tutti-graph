//! [`RendererLink`]: the control side of the link to the renderer, and what the graph sent over it.

use crate::graph::CommitError;
use crate::lifetime::{PendingWires, WireHistory};
use crate::store::Store;
use tutti_buffers::Float;
use tutti_graph_node::{Alignment, RenderConfig};
use tutti_graph_render::{Control, Instance, Metrics};
use tutti_graph_spec::{NodeKey, Topology};
use tutti_rt_seqlock::Generation;

/// The renderer's control end, which owns the render configuration, with the plan last sent and
/// its event wires. A send that fails changes neither.
pub(crate) struct RendererLink<F: Float> {
    control: Control<F>,
    last_sent: SentPlan,
    wires: WireHistory,
}

/// What the graph keeps of the plan it sent last.
#[derive(Debug)]
struct SentPlan {
    generation: Generation,
    alignment: Alignment,
}

impl<F: Float> RendererLink<F> {
    pub(crate) fn new(control: Control<F>) -> Self {
        Self {
            control,
            last_sent: SentPlan {
                generation: Generation::new(0),
                alignment: Alignment::ZERO,
            },
            wires: WireHistory::default(),
        }
    }

    pub(crate) const fn control(&self) -> &Control<F> {
        &self.control
    }

    pub(crate) const fn config(&self) -> &RenderConfig {
        self.control.config()
    }

    pub(crate) const fn metrics(&self) -> &Metrics {
        self.control.metrics()
    }

    /// Whether the plan last sent is not adopted yet.
    pub(crate) fn is_pending(&self) -> bool {
        self.control.is_pending()
    }

    /// The ticket of the plan last sent.
    pub(crate) const fn sent_generation(&self) -> Generation {
        self.last_sent.generation
    }

    /// The latency of the plan last sent.
    pub(crate) const fn sent_alignment(&self) -> Alignment {
        self.last_sent.alignment
    }

    /// Takes back each instance the renderer gave back and frees it in `store`.
    pub(crate) fn take_back(&mut self, store: &mut Store<F>) {
        while let Some(instance) = self.control.take_back() {
            store.free(*instance);
        }
    }

    /// Fixes the adoption frame of each draining wire whose replacing plan is adopted.
    pub(crate) fn record_adoption(&mut self) {
        let metrics = self.control.metrics();
        let adopted = metrics.running().generation;
        // Read after the generation: the frames are those of the adoption block or later.
        let frames = metrics.frames_rendered();
        self.wires.record_adoption(adopted, frames);
    }

    /// The ticket of the next plan over `topology`, whose nodes have the add numbers
    /// `add_number_of` gives, and the event wires to compile and send it with.
    pub(crate) fn prepare(
        &self,
        topology: &Topology,
        add_number_of: impl Fn(NodeKey) -> Option<u64>,
    ) -> (Generation, PendingWires) {
        let generation = self.last_sent.generation.next();
        let pending = self.wires.prepare(
            topology,
            &add_number_of,
            self.last_sent.generation,
            generation,
            self.control.metrics().frames_rendered(),
            self.control.config().max_block().samples(),
        );
        (generation, pending)
    }

    /// Sends `instance`, built for the wires `pending`, and keeps them as sent.
    ///
    /// # Errors
    ///
    /// [`CommitError::Disconnected`] once the renderer is dropped; the instance is freed in
    /// `store` and nothing else changes.
    pub(crate) fn send(
        &mut self,
        mut instance: Instance<F>,
        mut pending: PendingWires,
        store: &mut Store<F>,
    ) -> Result<(), CommitError> {
        // Read before the instance goes to the audio thread.
        pending.read_rates(instance.plan());
        if let Err(error) = instance.set_releases(pending.releases()) {
            store.free(instance);
            return Err(CommitError::Build(error));
        }
        let sent_plan = SentPlan {
            generation: instance.generation(),
            alignment: instance.plan().alignment(),
        };
        if let Err(instance) = self.control.send(Box::new(instance)) {
            // No send is pending, so the renderer is gone.
            store.free(*instance);
            return Err(CommitError::Disconnected);
        }
        self.wires.commit(pending);
        self.last_sent = sent_plan;
        Ok(())
    }
}
