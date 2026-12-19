//! [`Instance`], a verified plan with its memory and every record its operations need, built on the
//! control side.
// The control side: the tables are sized from the verified plan in this module and indexed by it.
#![allow(
    clippy::indexing_slicing,
    clippy::expect_used,
    reason = "control side: a verified plan's ids are in range of the tables built from it here"
)]

use crate::line::{AudioRing, EventList, LineStorage};
use crate::node::NodeHandle;
use crate::run::{Call, CallState, Op};
use crate::value::{AudioIn, AudioValue, EventIn, EventValue};
use core::alloc::Layout;
use core::ops::Range;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use tutti_buffers::{ChannelCount, Float};
use tutti_events::Timed;
use tutti_graph_memory::{AllocError, Memory, SharedBuffer};
use tutti_graph_node::{
    Alignment, AudioSource, EventPortState, EventRate, EventSource, PortIndex, RenderConfig,
};
use tutti_graph_pool::{ExclusiveCell, Schedule};
use tutti_graph_spec::{
    AudioLineSource, AudioSignal, EventSignal, Input, NodeKey, Operation, Plan, Port, ValueId,
};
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
    /// `nodes` holds the state of each node of the plan, and `lines` the delay lines of the instances
    /// before it. A line whose ring is wide and long enough is kept, contents and all; a line that
    /// must be longer gets a larger ring that reads the older frames from the one before it; a new
    /// line, or an audio line of a new width, starts silent (R107, R108). The values take two ranges
    /// of `memory`, one for audio and one for events, and each new ring or list its own; `lines` then
    /// holds this plan's lines and retires the rest.
    ///
    /// # Errors
    ///
    /// The [`AllocError`] of `memory` when it cannot give every range; nothing is taken then, and
    /// `lines` is unchanged.
    ///
    /// # Panics
    ///
    /// If `nodes` lacks the state of a node of the plan.
    pub fn new(
        plan: Plan,
        config: &RenderConfig,
        nodes: &BTreeMap<NodeKey, NodeHandle<F>>,
        lines: &mut LineStorage<F>,
        memory: &mut Memory,
        generation: Generation,
    ) -> Result<Self, AllocError> {
        let draft = plan.draft();
        let block = config.max_block.samples().get();
        let program = &draft.program;
        let storage = &draft.storage;

        // The audio values take their planes, then the silence buffer follows them.
        let values_len = storage.audio.len as usize * block;
        let silence = values_len..values_len + plan.silence_width().count() * block;
        let audio_len = silence.end;
        let event_len = storage.events.len as usize;
        let mut layouts = vec![
            Layout::array::<F>(audio_len.max(1)).expect("an arena of a verified plan fits memory"),
            Layout::array::<Timed<Ump>>(event_len.max(1))
                .expect("an arena of a verified plan fits memory"),
        ];

        // A ring holds the line and the block being fed: `ℓ + μ` frames (D60).
        let audio_plans: Vec<(AudioLineSource, usize, ChannelCount, LinePlan<AudioRing<F>>)> = plan
            .audio_lines()
            .iter()
            .map(|line| {
                let length = line.length.get();
                let existing = lines.audio.get(&line.source);
                let plan = match existing {
                    Some(ring) if ring.fits(line.size, length, block) => {
                        LinePlan::Keep(Arc::clone(ring))
                    }
                    _ => {
                        let capacity = length + block;
                        layouts.push(
                            Layout::array::<F>((line.size.count() * capacity).max(1))
                                .expect("a ring of a verified plan fits memory"),
                        );
                        // A ring is shared only at an equal width (R108).
                        let older = existing.filter(|ring| ring.fits(line.size, 0, 0));
                        LinePlan::Grow(capacity, older.map(Arc::clone))
                    }
                };
                (line.source, length, line.size, plan)
            })
            .collect();
        // A list holds the events of `ℓ` frames and the block being fed: `κ(⌈ℓ/μ⌉ + 1)` (D60).
        let event_plans: Vec<(Port<EventSource>, usize, LinePlan<EventList>)> = plan
            .event_lines()
            .iter()
            .map(|line| {
                let length = line.length.get();
                let rate = usize::try_from(line.size.get()).expect("a verified rate fits memory");
                let needed = rate.saturating_mul(length.div_ceil(block) + 1);
                let existing = lines.events.get(&line.source);
                let plan = match existing {
                    Some(list) if list.fits(needed) => LinePlan::Keep(Arc::clone(list)),
                    _ => {
                        layouts
                            .push(Layout::array::<u64>(needed.max(1)).expect("a list fits memory"));
                        layouts
                            .push(Layout::array::<Ump>(needed.max(1)).expect("a list fits memory"));
                        LinePlan::Grow(needed, existing.map(Arc::clone))
                    }
                };
                (line.source, length, plan)
            })
            .collect();

        let mut taken = memory.allocate_all(layouts)?.into_iter();
        let (Some(audio), Some(events)) = (taken.next(), taken.next()) else {
            unreachable!("two layouts give two ranges");
        };
        let audio_lines: BTreeMap<AudioLineSource, (Arc<AudioRing<F>>, usize)> = audio_plans
            .into_iter()
            .map(|(source, length, channels, plan)| {
                let ring = match plan {
                    LinePlan::Keep(ring) => ring,
                    LinePlan::Grow(capacity, older) => {
                        let allocation = taken.next().expect("a range for each new ring");
                        AudioRing::new(allocation, channels, capacity, older)
                    }
                };
                (source, (ring, length))
            })
            .collect();
        let event_lines: BTreeMap<Port<EventSource>, (Arc<EventList>, usize)> = event_plans
            .into_iter()
            .map(|(source, length, plan)| {
                let list = match plan {
                    LinePlan::Keep(list) => list,
                    LinePlan::Grow(capacity, older) => {
                        let frames = taken.next().expect("a range for each new list");
                        let values = taken.next().expect("a range for each new list");
                        EventList::new(frames, values, capacity, older)
                    }
                };
                (source, (list, length))
            })
            .collect();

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

        // The value each line is fed from: what the port of its source writes, or the sum of an
        // output's wires.
        let mut audio_feeds: BTreeMap<ValueId<AudioSignal>, (Arc<AudioRing<F>>, usize)> =
            BTreeMap::new();
        let mut event_feeds: BTreeMap<ValueId<EventSignal>, (Arc<EventList>, usize)> =
            BTreeMap::new();
        for (_, operation) in draft.tasks.operations() {
            match operation {
                Operation::Process(process) => {
                    for (source, line) in &audio_lines {
                        let AudioLineSource::Source(port) = source else {
                            continue;
                        };
                        if port.node == process.node {
                            let value = match port.index {
                                AudioSource::Output(output) => {
                                    process.audio.outputs.get(output.position()).copied()
                                }
                                AudioSource::Mut(port) => process
                                    .audio
                                    .in_place
                                    .get(port.position())
                                    .map(|tie| tie.output),
                            };
                            audio_feeds.insert(value.expect("a verified port"), line.clone());
                        }
                    }
                    for (port, line) in &event_lines {
                        if port.node == process.node {
                            let value = match port.index {
                                EventSource::Output(output) => {
                                    process.events.outputs.get(output.position()).copied()
                                }
                                EventSource::Mut(port) => process
                                    .events
                                    .in_place
                                    .get(port.position())
                                    .map(|tie| tie.output),
                            };
                            event_feeds.insert(value.expect("a verified port"), line.clone());
                        }
                    }
                }
                Operation::SumAudio(sum) => {
                    if let Some(line) = audio_lines.get(&AudioLineSource::Output(sum.port.node)) {
                        audio_feeds.insert(sum.output, line.clone());
                    }
                }
                _ => {}
            }
        }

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
                    Operation::DelayAudio(delay) => Op::DelayAudio {
                        ring: Arc::clone(&audio_lines.get(&delay.line).expect("a verified line").0),
                        length: delay.length.get(),
                        output: audio_value(delay.output),
                    },
                    Operation::DelayEvents(delay) => Op::DelayEvents {
                        list: Arc::clone(&event_lines.get(&delay.line).expect("a verified line").0),
                        length: delay.length.get(),
                        output: event_value(delay.output),
                    },
                });
                // A line is fed right after the operation that writes its value, before any tap (V2).
                for value in operation.writes::<AudioSignal>() {
                    if let Some((ring, length)) = audio_feeds.get(&value) {
                        ops.push(Op::FeedAudio {
                            value: audio_value(value),
                            ring: Arc::clone(ring),
                            length: *length,
                        });
                    }
                }
                for value in operation.writes::<EventSignal>() {
                    if let Some((list, length)) = event_feeds.get(&value) {
                        ops.push(Op::FeedEvents {
                            value: event_value(value),
                            list: Arc::clone(list),
                            length: *length,
                        });
                    }
                }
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
        lines.replace(
            audio_lines
                .into_iter()
                .map(|(source, (ring, _))| (source, ring))
                .collect(),
            event_lines
                .into_iter()
                .map(|(source, (list, _))| (source, list))
                .collect(),
        );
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

/// What a line of a new plan takes: its ring or list as it is, or a new one of a capacity after the
/// one before it.
enum LinePlan<T> {
    Keep(Arc<T>),
    Grow(usize, Option<Arc<T>>),
}
