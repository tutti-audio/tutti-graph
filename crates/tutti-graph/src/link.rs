//! [`RendererLink`]: the control side of the link to the renderer, and what the graph sent over it.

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
    state_before_last_send: Option<WiresAndLines<F>>,
    /// The instances that came back or were replaced, each until it is freed. Freeing one may drop
    /// processors, which is code of the app, so a send puts them here.
    #[expect(clippy::vec_box, reason = "a push moves a box and not an instance")]
    discarded: Vec<Box<Instance<F>>>,
    /// The states a send had no more use for, each until it is freed: their size is that of the
    /// graph.
    discarded_states: Vec<WiresAndLines<F>>,
    /// The wires a replacing send took the place of, until they are freed.
    discarded_wires: Vec<WireHistory>,
}

/// The wires and lines of the graph as they were at one time: before the last send, or, for what
/// [`RendererLink::rewind_last_send`] returns, before it was called.
pub(crate) struct WiresAndLines<F: Float> {
    wires: WireHistory,
    lines: LineSnapshot<F>,
}

/// What the graph keeps of the plan it sent last.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SentPlan {
    generation: Generation,
    alignment: Alignment,
    interrupts_sound: bool,
}

impl SentPlan {
    pub(crate) const fn interrupts_sound(&self) -> bool {
        self.interrupts_sound
    }

    pub(crate) const fn alignment(&self) -> Alignment {
        self.alignment
    }
}

impl<F: Float> RendererLink<F> {
    pub(crate) fn new(control: Control<F>) -> Self {
        Self {
            control,
            last_sent: SentPlan {
                generation: Generation::new(0),
                alignment: Alignment::ZERO,
                interrupts_sound: false,
            },
            wires: WireHistory::default(),
            state_before_last_send: None,
            discarded: Vec::new(),
            discarded_states: Vec::new(),
            discarded_wires: Vec::new(),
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

    /// Takes back each instance the renderer gave back and frees it in `store`, with all that
    /// waits to be freed.
    pub(crate) fn take_back(&mut self, store: &mut Store<F>) {
        self.take_back_unfreed();
        self.free_discarded(store);
    }

    /// Takes back each instance the renderer gave back, to be freed later.
    fn take_back_unfreed(&mut self) {
        while let Some(instance) = self.control.take_back() {
            self.discarded.push(instance);
        }
    }

    /// Frees what sends have put aside.
    pub(crate) fn free_discarded(&mut self, store: &mut Store<F>) {
        for instance in self.discarded.drain(..) {
            store.free(*instance);
        }
        self.discarded_states.clear();
        self.discarded_wires.clear();
    }

    /// Makes room for what one send puts aside, so that it does not have to.
    pub(crate) fn reserve_for_send(&mut self) {
        // The instances the renderer can have given back, and the one replaced.
        self.discarded.reserve(8);
        self.discarded_states.reserve(2);
        self.discarded_wires.reserve(1);
    }

    /// Returns `true` once the renderer is dropped.
    pub(crate) fn is_renderer_dropped(&self) -> bool {
        self.control.is_renderer_dropped()
    }

    /// Keeps what [`rewind_last_send`](Self::rewind_last_send) returned until it is freed, once a
    /// send has made it of no use.
    pub(crate) fn discard_state(&mut self, state: WiresAndLines<F>) {
        self.discarded_states.push(state);
    }

    /// Keeps `instance`, which is not sent, until it is freed.
    fn discard(&mut self, instance: Box<Instance<F>>) {
        self.discarded.push(instance);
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
    pub(crate) fn rewind_last_send(&mut self, store: &mut Store<F>) -> Option<WiresAndLines<F>> {
        self.forget_taken_send();
        // Cloned, not moved out: while a plan may wait, what it was built on stays here. A panic
        // while its replacement is built leaves the wires and lines rewound. No code of the app
        // runs there.
        let base = self.state_before_last_send.as_ref()?;
        let state_of_last_send = WiresAndLines {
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
        state_of_last_send: WiresAndLines<F>,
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
    pub(crate) fn finish_instance(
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
            interrupts_sound: pending.interrupts_sound(),
        })
    }

    /// Puts `instance`, built for the wires `wires` after
    /// [`rewind_last_send`](Self::rewind_last_send), in the place of the one last sent. It drops
    /// nothing and frees nothing.
    ///
    /// # Errors
    ///
    /// `instance` and `wires`, if the renderer took the one last sent meanwhile: they are to be
    /// built again, after [`restore_last_send`](Self::restore_last_send).
    pub(crate) fn replace_pending(
        &mut self,
        instance: Box<Instance<F>>,
        wires: WireHistory,
        sent_plan: SentPlan,
    ) -> Result<(), (Box<Instance<F>>, WireHistory)> {
        match self.control.replace_pending(instance) {
            Ok(waiting) => {
                self.discard(waiting);
                // What was before the replaced one is what is before this one.
                let replaced = std::mem::replace(&mut self.wires, wires);
                self.discarded_wires.push(replaced);
                self.last_sent = sent_plan;
                Ok(())
            }
            Err(instance) => {
                // It is taken: there is nothing left to go back to.
                self.discarded_states
                    .extend(self.state_before_last_send.take());
                Err((instance, wires))
            }
        }
    }

    /// Sends `instance`, built for `wires` over the lines `lines_before_send`, and
    /// keeps them as sent. It drops nothing and frees nothing.
    ///
    /// # Errors
    ///
    /// Once the renderer is dropped; the instance is put aside and nothing else changes.
    pub(crate) fn send(
        &mut self,
        mut instance: Box<Instance<F>>,
        wires: WireHistory,
        sent_plan: SentPlan,
        lines_before_send: LineSnapshot<F>,
    ) -> Result<(), ()> {
        // Nothing of ours waits, so the slot refuses only while a returned instance is not taken
        // back, or while the renderer is being dropped. Both end by themselves.
        loop {
            // The renderer may give the replaced one back between the two calls.
            self.take_back_unfreed();
            match self.control.send(instance) {
                Ok(()) => break,
                Err(refused) if self.control.is_renderer_dropped() => {
                    self.discard(refused);
                    return Err(());
                }
                // This fails, as nothing of ours waits. If something did, `send` would be refused
                // for ever: it is replaced after all, so that release builds end the loop too.
                Err(refused) => match self.control.replace_pending(refused) {
                    Ok(waiting) => {
                        debug_assert!(false, "a sent instance waited where none may");
                        self.discard(waiting);
                        break;
                    }
                    Err(refused) => instance = refused,
                },
            }
            std::thread::yield_now();
        }
        let earlier = self.state_before_last_send.replace(WiresAndLines {
            wires: std::mem::replace(&mut self.wires, wires),
            lines: lines_before_send,
        });
        self.discarded_states.extend(earlier);
        self.last_sent = sent_plan;
        Ok(())
    }
}
