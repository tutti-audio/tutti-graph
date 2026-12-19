//! [`Instance`], a verified plan with its memory and every record its operations need, built on the
//! control side.
// The control side: the tables are sized from the verified plan in this module and indexed by it.
#![allow(
    clippy::indexing_slicing,
    clippy::expect_used,
    reason = "control side: a verified plan's ids are in range of the tables built from it here"
)]

use crate::node::NodeHandle;
use crate::run::{Call, CallState, Op};
use crate::value::{AudioIn, AudioValue, EventIn, EventValue};
use core::alloc::Layout;
use core::ops::Range;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_memory::{AllocError, Memory, SharedBuffer};
use tutti_graph_node::{Alignment, EventPortState, EventRate, RenderConfig};
use tutti_graph_pool::{ExclusiveCell, Schedule};
use tutti_graph_spec::{AudioSignal, EventSignal, Input, NodeKey, Operation, Plan, ValueId};
use tutti_rt_seqlock::Generation;
use tutti_ump::Ump;

/// A [`Plan`] made ready to run: its values placed in memory, its schedule built, and every
/// operation resolved to the ranges, cells and node states it touches.
///
/// The graph builds one per commit, on the control side, and sends it to the [`Renderer`]; the
/// renderer gives the one it replaces back. The memory of its values comes from the graph's
/// [`Memory`] and goes back to it with [`free`](Self::free): an instance that is dropped instead
/// keeps its ranges taken.
///
/// [`Renderer`]: crate::Renderer
#[must_use = "an instance holds ranges of the memory: give them back with `Instance::free`"]
pub struct Instance<F: Float> {
    plan: Plan,
    generation: Generation,
    pub(crate) schedule: Schedule,
    /// The operations of each task, by task position: the schedule is built from the same list.
    pub(crate) tasks: Box<[Box<[Op<F>]>]>,
    /// The audio values, cut at their boundaries, and the silence buffer after them.
    pub(crate) audio: SharedBuffer<F>,
    /// The event values, cut at their boundaries.
    pub(crate) events: SharedBuffer<Timed<Ump>>,
    /// The silence buffer in `audio`: whole planes of the largest block, never written.
    pub(crate) silence: Range<usize>,
    /// The frames of the largest block: the length of every plane of a value.
    pub(crate) block: usize,
    /// The graph's outputs and what each reads.
    pub(crate) outputs: Box<[(NodeKey, AudioIn)]>,
    pub(crate) alignment: Alignment,
    /// Where each node's call is, by key: its task and its place in the task.
    calls: Box<[(NodeKey, usize, usize)]>,
}

impl<F: Float> core::fmt::Debug for Instance<F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Instance")
            .field("generation", &self.generation)
            .field("tasks", &self.tasks.len())
            .finish_non_exhaustive()
    }
}

impl<F: Float> Instance<F> {
    /// Builds the instance of `plan` for blocks of `config`, with the ticket `generation`.
    ///
    /// `nodes` holds the state of each node of the plan. The values take two ranges of `memory`, one
    /// for audio and one for events, both or neither.
    ///
    /// # Errors
    ///
    /// The [`AllocError`] of `memory` when it cannot give the two ranges; nothing is taken then.
    ///
    /// # Panics
    ///
    /// If `nodes` lacks the state of a node of the plan, and if the plan has a delay line: lines are
    /// not built yet.
    pub fn new(
        plan: Plan,
        config: &RenderConfig,
        nodes: &BTreeMap<NodeKey, NodeHandle<F>>,
        memory: &mut Memory,
        generation: Generation,
    ) -> Result<Self, AllocError> {
        assert!(
            plan.audio_lines().is_empty() && plan.event_lines().is_empty(),
            "delay lines are not built yet"
        );
        let draft = plan.draft();
        let block = config.max_block.samples().get();
        let program = &draft.program;
        let storage = &draft.storage;

        // The audio values take their planes, then the silence buffer follows them.
        let values_len = storage.audio.len as usize * block;
        let silence = values_len..values_len + plan.silence_width().count() * block;
        let audio_len = silence.end;
        let event_len = storage.events.len as usize;
        let layouts = [
            Layout::array::<F>(audio_len.max(1)).expect("an arena of a verified plan fits memory"),
            Layout::array::<Timed<Ump>>(event_len.max(1))
                .expect("an arena of a verified plan fits memory"),
        ];
        let mut taken = memory.allocate_all(layouts)?.into_iter();
        let (Some(audio), Some(events)) = (taken.next(), taken.next()) else {
            unreachable!("two layouts give two ranges");
        };

        let audio_range = |id: ValueId<AudioSignal>| {
            let start = storage.audio.offsets[id.get() as usize] as usize * block;
            let channels = program.audio.get(id).expect("a verified value");
            (start..start + channels.count() * block, channels)
        };
        let event_range = |id: ValueId<EventSignal>| {
            let start = storage.events.offsets[id.get() as usize] as usize;
            let rate = program.events.get(id).expect("a verified value");
            start..start + usize::try_from(rate.get()).expect("a rate a slot range holds")
        };
        let audio_boundaries = (0..program.audio.len())
            .flat_map(|index| {
                let range = audio_range(ValueId::new(index as u32)).0;
                [range.start, range.end]
            })
            .chain([silence.start, silence.end]);
        let event_boundaries = (0..program.events.len()).flat_map(|index| {
            let range = event_range(ValueId::new(index as u32));
            [range.start, range.end]
        });
        let audio = audio
            .into_buffer::<F>(audio_len.max(1))
            .into_shared(audio_boundaries);
        let events = events
            .into_buffer::<Timed<Ump>>(event_len.max(1))
            .into_shared(event_boundaries);

        // One cell per value: the records of every operation that touches a value share it.
        let audio_silent: Vec<Arc<AtomicBool>> = (0..program.audio.len())
            .map(|_| Arc::new(AtomicBool::new(false)))
            .collect();
        let event_len_cells: Vec<Arc<AtomicUsize>> = (0..program.events.len())
            .map(|_| Arc::new(AtomicUsize::new(0)))
            .collect();
        let audio_value = |id: ValueId<AudioSignal>| {
            let (range, channels) = audio_range(id);
            AudioValue {
                range,
                channels,
                silent: Arc::clone(&audio_silent[id.get() as usize]),
            }
        };
        let event_value = |id: ValueId<EventSignal>| EventValue {
            slots: event_range(id),
            len: Arc::clone(&event_len_cells[id.get() as usize]),
        };
        let audio_read = |input: Input<AudioSignal>| match input {
            Input::Value(id) => AudioIn::Value(audio_value(id)),
            Input::Silence(channels) => AudioIn::Silence(channels),
        };
        let event_read = |input: Input<EventSignal>| match input {
            Input::Value(id) => EventIn::Value(event_value(id)),
            Input::Silence(()) => EventIn::Silence,
        };

        let mut tasks = Vec::with_capacity(draft.tasks.len());
        let mut calls = Vec::new();
        for task in draft.tasks.task_list() {
            let mut ops = Vec::new();
            for operation in task.operations.iter() {
                ops.push(match operation {
                    Operation::Process(process) => {
                        let events = &process.events;
                        // Each port is checked against its push limit, with a ring as large as the
                        // port's value: the floor of the plan is the rate it carries (D80).
                        let sizes = events
                            .outputs
                            .iter()
                            .chain(events.in_place.iter().map(|tie| &tie.output))
                            .map(|&id| program.events.get(id).expect("a verified value"));
                        let limits = plan.push_limits(process.node).map(|(_, limit)| limit);
                        let ports: Box<[EventPortState]> = limits
                            .zip(sizes)
                            .map(|(limit, size)| {
                                EventPortState::new(EventRate::with_capacity(
                                    limit,
                                    size,
                                    config.max_block,
                                ))
                            })
                            .collect();
                        assert_eq!(
                            ports.len(),
                            events.outputs.len() + events.in_place.len(),
                            "a push limit for each event source of a node"
                        );
                        calls.push((process.node, tasks.len(), ops.len()));
                        Op::Process(Call {
                            key: process.node,
                            node: Arc::clone(
                                nodes.get(&process.node).expect("a state for each node"),
                            ),
                            arrival: plan
                                .arrival(process.node)
                                .expect("an arrival for each node"),
                            audio_inputs: process
                                .audio
                                .inputs
                                .iter()
                                .map(|&i| audio_read(i))
                                .collect(),
                            audio_outputs: process
                                .audio
                                .outputs
                                .iter()
                                .map(|&o| audio_value(o))
                                .collect(),
                            audio_in_place: process
                                .audio
                                .in_place
                                .iter()
                                .map(|tie| (audio_value(tie.input), audio_value(tie.output)))
                                .collect(),
                            event_inputs: events.inputs.iter().map(|&i| event_read(i)).collect(),
                            event_outputs: events.outputs.iter().map(|&o| event_value(o)).collect(),
                            event_in_place: events
                                .in_place
                                .iter()
                                .map(|tie| (event_value(tie.input), event_value(tie.output)))
                                .collect(),
                            state: ExclusiveCell::new(CallState { ports, counted: 0 }),
                        })
                    }
                    Operation::SumAudio(sum) => Op::SumAudio {
                        inputs: sum.inputs.iter().map(|&id| audio_value(id)).collect(),
                        output: audio_value(sum.output),
                    },
                    Operation::SumEvents(sum) => Op::SumEvents {
                        inputs: sum.inputs.iter().map(|&id| event_value(id)).collect(),
                        output: event_value(sum.output),
                    },
                    Operation::DuplicateAudio(copy) => Op::DuplicateAudio {
                        input: audio_read(copy.input),
                        output: audio_value(copy.output),
                    },
                    Operation::DuplicateEvents(copy) => Op::DuplicateEvents {
                        input: event_read(copy.input),
                        output: event_value(copy.output),
                    },
                    Operation::DelayAudio(_) | Operation::DelayEvents(_) => {
                        unreachable!("a plan with no line has no delay")
                    }
                });
            }
            tasks.push(ops.into_boxed_slice());
        }
        let outputs = program
            .outputs
            .iter()
            .map(|output| (output.node, audio_read(output.value)))
            .collect();
        let schedule = Schedule::from_successors(draft.tasks.tasks().map(|(id, _)| {
            let priority = draft.tasks.priority()[id.index()].get();
            let successors = draft
                .tasks
                .successors(id)
                .iter()
                .map(|next| tutti_graph_pool::TaskId::new(next.get()));
            (priority, successors)
        }))
        .expect("a verified task graph is a schedule");
        let alignment = plan.alignment();
        calls.sort_unstable();
        Ok(Self {
            calls: calls.into_boxed_slice(),
            plan,
            generation,
            schedule,
            tasks: tasks.into_boxed_slice(),
            audio,
            events,
            silence,
            block,
            outputs,
            alignment,
        })
    }

    /// The call of `node` in this instance, if it has one.
    fn call_of(&self, node: NodeKey) -> Option<&Call<F>> {
        let at = self
            .calls
            .binary_search_by_key(&node, |&(key, _, _)| key)
            .ok()?;
        let &(_, task, op) = self.calls.get(at)?;
        match self.tasks.get(task)?.get(op)? {
            Op::Process(call) => Some(call),
            _ => None,
        }
    }

    /// Copies into each event port's rate the frames the same port kept in `old`, the instance this
    /// one replaces, so a port's window spans the swap (D80). A node `old` did not have, by its state
    /// and not its key, starts with empty rates. Run on the audio thread at adoption: it allocates
    /// nothing, and its work is bounded by the calls and ports of the two instances.
    pub(crate) fn carry_rates_from(&self, old: &Self) {
        for &(key, _, _) in &*self.calls {
            let (Some(new), Some(previous)) = (self.call_of(key), old.call_of(key)) else {
                continue;
            };
            if !Arc::ptr_eq(&new.node, &previous.node) {
                continue;
            }
            let mut state = new.state.lock();
            let before = previous.state.lock();
            for (port, kept) in state.ports.iter_mut().zip(before.ports.iter()) {
                port.rate_mut().copy_from(kept.rate());
            }
        }
    }

    /// The plan this instance runs.
    #[must_use]
    pub const fn plan(&self) -> &Plan {
        &self.plan
    }

    /// The ticket the instance was built with, which the renderer publishes once it adopts it.
    #[must_use]
    pub const fn generation(&self) -> Generation {
        self.generation
    }

    /// Gives the instance's ranges back to `memory`, the one it was built from.
    ///
    /// # Panics
    ///
    /// If `memory` is not the memory the instance was built from.
    pub fn free(self, memory: &mut Memory) {
        memory.free(self.audio.into_buffer().into_allocation());
        memory.free(self.events.into_buffer().into_allocation());
    }
}
