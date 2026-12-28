//! [`RendererLink`]: the control side of the link to the renderer, and what the graph sent over it.

use crate::graph::CommitError;
use crate::lifetime::{PendingWires, WireHistory};
use crate::store::Store;
use tutti_buffers::Float;
use tutti_graph_node::{Alignment, RenderConfig};
use tutti_graph_render::{BuildError, Control, Instance, LineSnapshot, Metrics};
use tutti_graph_spec::{NodeKey, Topology};
use tutti_rt_seqlock::Generation;

/// The renderer's control end, which owns the render configuration, with the plan last sent and
/// its event wires. A send that fails changes neither.
pub(crate) struct RendererLink<F: Float> {
    control: Control<F>,
    last_sent: SentPlan,
    wires: WireHistory,
    /// What the graph held before it sent the last plan, kept while the renderer may still not
    /// have taken that plan.
    state_before_last_send: Option<StateBeforeSend<F>>,
}

/// The wires and lines as they were before a send.
struct StateBeforeSend<F: Float> {
    wires: WireHistory,
    lines: LineSnapshot<F>,
}

/// The graph as it was before [`RendererLink::rewind_last_send`].
pub(crate) struct StateOfLastSend<F: Float> {
    wires: WireHistory,
    lines: LineSnapshot<F>,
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
            state_before_last_send: None,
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

    /// Takes the graph back to what it was before the last send, to build a plan that replaces the
    /// one last sent, and returns how it was, to [`restore_last_send`](Self::restore_last_send)
    /// with. `None` if the renderer has taken that plan, or is taking it.
    pub(crate) fn rewind_last_send(&mut self, store: &mut Store<F>) -> Option<StateOfLastSend<F>> {
        self.forget_taken_send();
        // Cloned, not moved out: while a plan may wait, what it was built on stays here. A panic
        // while its replacement is built leaves the wires and lines rewound. No code of the app
        // runs there.
        let base = self.state_before_last_send.as_ref()?;
        let state_of_last_send = StateOfLastSend {
            lines: store.lines(),
            wires: std::mem::replace(&mut self.wires, base.wires.clone()),
        };
        store.restore_lines(base.lines.clone());
        self.record_adoption();
        Some(state_of_last_send)
    }

    /// Undoes [`rewind_last_send`](Self::rewind_last_send): the plan last sent stays the last one.
    pub(crate) fn restore_last_send(
        &mut self,
        state_of_last_send: StateOfLastSend<F>,
        store: &mut Store<F>,
    ) {
        self.wires = state_of_last_send.wires;
        store.restore_lines(state_of_last_send.lines);
        self.record_adoption();
    }

    /// Forgets how the graph was before the last send, once the renderer has taken it.
    pub(crate) fn forget_taken_send(&mut self) {
        if !self.control.is_pending() {
            self.state_before_last_send = None;
        }
    }

    /// Makes `instance` ready to send: its releases and the plan's figures.
    fn finish_instance(
        &self,
        instance: &mut Instance<F>,
        pending: &mut PendingWires,
    ) -> Result<SentPlan, BuildError> {
        // Read before the instance goes to the audio thread.
        pending.read_rates(instance.plan());
        instance.set_releases(pending.releases())?;
        Ok(SentPlan {
            generation: instance.generation(),
            alignment: instance.plan().alignment(),
        })
    }

    /// Puts `instance`, built for the wires `pending` after
    /// [`rewind_last_send`](Self::rewind_last_send), in the place of the one last sent, and
    /// returns that one, to free. `Ok(None)` if the renderer took that one meanwhile: the instance
    /// is freed, the graph is as it was before `rewind_last_send`, and it is to be built again.
    ///
    /// # Errors
    ///
    /// [`CommitError::Build`], with the graph as it was before `rewind_last_send`.
    pub(crate) fn replace_pending(
        &mut self,
        mut instance: Instance<F>,
        mut pending: PendingWires,
        state_of_last_send: StateOfLastSend<F>,
        store: &mut Store<F>,
    ) -> Result<Option<Box<Instance<F>>>, CommitError> {
        let sent_plan = match self.finish_instance(&mut instance, &mut pending) {
            Ok(sent_plan) => sent_plan,
            Err(error) => {
                self.restore_last_send(state_of_last_send, store);
                store.free(instance);
                return Err(CommitError::Build(error));
            }
        };
        match self.control.replace_pending(Box::new(instance)) {
            Ok(waiting) => {
                // What was before the replaced one is what is before this one.
                self.wires = pending.into_history();
                self.last_sent = sent_plan;
                Ok(Some(waiting))
            }
            Err(instance) => {
                self.restore_last_send(state_of_last_send, store);
                // It is taken: there is nothing left to go back to.
                self.state_before_last_send = None;
                store.free(*instance);
                Ok(None)
            }
        }
    }

    /// Sends `instance`, built for the wires `pending` over the lines `lines_before_send`, and
    /// keeps them as sent. Returns an instance only if one waited where none may: it was replaced,
    /// and is the caller's to free.
    ///
    /// # Errors
    ///
    /// [`CommitError::Disconnected`] once the renderer is dropped; the instance is freed in
    /// `store` and nothing else changes.
    pub(crate) fn send(
        &mut self,
        mut instance: Instance<F>,
        mut pending: PendingWires,
        lines_before_send: LineSnapshot<F>,
        store: &mut Store<F>,
    ) -> Result<Option<Box<Instance<F>>>, CommitError> {
        let sent_plan = match self.finish_instance(&mut instance, &mut pending) {
            Ok(sent_plan) => sent_plan,
            Err(error) => {
                store.free(instance);
                return Err(CommitError::Build(error));
            }
        };
        let mut instance = Box::new(instance);
        // Nothing of ours waits, so the slot refuses only while a returned instance is not taken
        // back, or while the renderer is being dropped. Both end by themselves.
        let waiting = loop {
            // The renderer may give the replaced one back between the two calls.
            self.take_back(store);
            match self.control.send(instance) {
                Ok(()) => break None,
                Err(refused) if self.control.is_renderer_dropped() => {
                    store.free(*refused);
                    return Err(CommitError::Disconnected);
                }
                // This fails, as nothing of ours waits. If something did, `send` would be refused
                // for ever: it is replaced after all, so that release builds end the loop too.
                Err(refused) => match self.control.replace_pending(refused) {
                    Ok(waiting) => break Some(waiting),
                    Err(refused) => instance = refused,
                },
            }
            std::thread::yield_now();
        };
        self.state_before_last_send = Some(StateBeforeSend {
            wires: std::mem::replace(&mut self.wires, pending.into_history()),
            lines: lines_before_send,
        });
        self.last_sent = sent_plan;
        Ok(waiting)
    }
}
