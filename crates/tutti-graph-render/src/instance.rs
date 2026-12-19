//! [`Instance`], a verified plan with its memory and every record its operations need, built on the
//! control side.
// The control side: the tables are sized from the verified plan in this module and indexed by it.
#![allow(
    clippy::indexing_slicing,
    clippy::expect_used,
    reason = "control side: a verified plan's ids are in range of the tables built from it here"
)]

use crate::line::{AudioRing, EventList, Kept, LineStorage};
use crate::node::NodeHandle;
use crate::run::{Call, CallState, Op};
use crate::value::{AudioIn, AudioValue, EventIn, EventValue};
use core::alloc::Layout;
use core::alloc::LayoutError;
use core::ops::Range;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_memory::{AllocError, Memory, SharedBuffer};
use tutti_graph_node::{
    Alignment, AudioSource, EventPortState, EventRate, EventSource, PortIndex, RenderConfig,
    RingTooLarge,
};
use tutti_graph_pool::{ExclusiveCell, Schedule};
use tutti_graph_spec::{
    AudioLineSource, AudioSignal, EventSignal, Input, NodeKey, Operation, Plan, Port, Sent, ValueId,
};
use tutti_rt_metrics::SharedCounter;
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
    /// The event lists of the plan, which take what the lists they replace hold at adoption.
    event_lists: Box<[Arc<EventList>]>,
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
    /// [`BuildError::MissingNode`] if `nodes` lacks the state of a node of the plan,
    /// [`BuildError::TooLarge`] if a buffer of the plan is larger than an address counts,
    /// [`BuildError::Ring`] if an event port's rate ring is larger than memory gives, and
    /// [`BuildError::Alloc`] when `memory` cannot give every range. Nothing is taken then, and `lines`
    /// is unchanged.
    ///
    /// # Panics
    ///
    /// Never for a plan `Plan::verify` made: each lookup of a value, line or arrival is one the
    /// verified plan has.
    pub fn new(
        plan: Plan,
        config: &RenderConfig,
        nodes: &BTreeMap<NodeKey, NodeHandle<F>>,
        lines: &mut LineStorage<F>,
        memory: &mut Memory,
        generation: Generation,
    ) -> Result<Self, BuildError> {
        let draft = plan.draft();
        let program = &draft.program;
        // Every node's state is there, and its ports' rates are made, before any memory is taken.
        // Each port is checked against its rate, with a ring as large as the port's value.
        let mut port_rates: BTreeMap<NodeKey, Box<[EventPortState]>> = BTreeMap::new();
        for (_, operation) in draft.tasks.operations() {
            let Operation::Process(process) = operation else {
                continue;
            };
            if !nodes.contains_key(&process.node) {
                return Err(BuildError::MissingNode(process.node));
            }
            let events = &process.events;
            let sizes = events
                .outputs
                .iter()
                .chain(events.in_place.iter().map(|tie| &tie.output))
                .map(|&id| program.events.get(id).expect("a verified value"));
            let limits = plan.event_rates(process.node).map(|(_, limit)| limit);
            let ports = limits
                .zip(sizes)
                .map(|(limit, size)| {
                    EventRate::with_capacity(limit, size, config.max_block())
                        .map(EventPortState::new)
                })
                .collect::<Result<Box<[EventPortState]>, _>>()?;
            assert_eq!(
                ports.len(),
                events.outputs.len() + events.in_place.len(),
                "a push limit for each event source of a node"
            );
            port_rates.insert(process.node, ports);
        }
        let block = config.max_block().samples().get();
        let storage = &draft.storage;

        // The audio values take their planes, then the silence buffer follows them.
        let values_len = product(storage.audio.len as usize, block)?;
        let silence_len = product(plan.silence_width().count(), block)?;
        let audio_len = values_len
            .checked_add(silence_len)
            .ok_or(BuildError::TooLarge(None))?;
        let silence = values_len..audio_len;
        let event_len = storage.events.len as usize;
        let mut layouts = vec![
            array::<F>(audio_len.max(1))?,
            array::<Timed<Ump>>(event_len.max(1))?,
        ];

        // A ring holds the line and the block being fed: `ℓ + μ` frames (D60).
        let mut audio_plans = Vec::with_capacity(plan.audio_lines().len());
        for line in plan.audio_lines().iter() {
            let length = line.length.get();
            let existing = lines.audio.get(&line.source);
            let line_plan = match existing {
                Some(ring) if ring.fits(line.size, length, block) => {
                    LinePlan::Keep(Arc::clone(ring))
                }
                _ => {
                    let capacity = length
                        .checked_add(block)
                        .ok_or(BuildError::TooLarge(None))?;
                    layouts.push(array::<F>(product(line.size.count(), capacity)?.max(1))?);
                    // A ring is shared only at an equal width (R108).
                    let older = existing.filter(|ring| ring.fits(line.size, 0, 0));
                    LinePlan::Grow(capacity, older.map(Arc::clone))
                }
            };
            audio_plans.push((line.source, length, line.size, line_plan));
        }
        // The plans whose events the delays of each event line deliver: a grown list takes only those of the list it replaces.
        let mut delivered: BTreeMap<Port<EventSource>, Vec<Sent>> = BTreeMap::new();
        for (_, operation) in draft.tasks.operations() {
            if let Operation::DelayEvents(delay) = operation {
                delivered.entry(delay.line).or_default().push(delay.sent);
            }
        }
        // A list holds the events of `ℓ` frames and the block being fed: `κ(⌈ℓ/μ⌉ + 1)` (D60).
        let mut event_plans = Vec::with_capacity(plan.event_lines().len());
        for line in plan.event_lines().iter() {
            let length = line.length.get();
            let rate = usize::try_from(line.size.get()).map_err(|_| BuildError::TooLarge(None))?;
            let needed = product(rate, length.div_ceil(block) + 1)?;
            let existing = lines.events.get(&line.source);
            let line_plan = match existing {
                Some(list) if list.fits(needed) => LinePlan::Keep(Arc::clone(list)),
                _ => {
                    layouts.push(array::<Kept>(needed.max(1))?);
                    LinePlan::Grow(needed, existing.map(Arc::clone))
                }
            };
            event_plans.push((line.source, length, line_plan));
        }

        // One range for each layout, in order (`Memory::allocate_all`).
        let mut taken = memory.allocate_all(layouts)?.into_iter();
        let (Some(audio), Some(events)) = (taken.next(), taken.next()) else {
            unreachable!("allocate_all gives a range for each of the two arenas' layouts");
        };
        let audio_lines: BTreeMap<AudioLineSource, (Arc<AudioRing<F>>, usize)> = audio_plans
            .into_iter()
            .map(|(source, length, channels, line_plan)| {
                let ring = match line_plan {
                    LinePlan::Keep(ring) => ring,
                    LinePlan::Grow(capacity, older) => {
                        let data = taken
                            .next()
                            .expect("allocate_all gives a range for each ring's layout")
                            .into_buffer::<F>((channels.count() * capacity).max(1))
                            .expect("a ring's range is allocated for its channels and capacity");
                        AudioRing::new(data, channels, capacity, older)
                    }
                };
                (source, (ring, length))
            })
            .collect();
        let event_lines: BTreeMap<Port<EventSource>, (Arc<EventList>, usize)> = event_plans
            .into_iter()
            .map(|(source, length, line_plan)| {
                let list = match line_plan {
                    LinePlan::Keep(list) => list,
                    LinePlan::Grow(capacity, older) => {
                        let kept = taken
                            .next()
                            .expect("allocate_all gives a range for each list's layout")
                            .into_buffer::<Kept>(capacity.max(1))
                            .expect("a list's range is allocated for its capacity");
                        let taps = delivered.get(&source).cloned().unwrap_or_default();
                        EventList::new(kept, capacity, older, length, taps.into_boxed_slice())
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
            .expect("the audio arena's range is allocated for `audio_len` samples")
            .into_shared(audio_boundaries);
        let events = events
            .into_buffer::<Timed<Ump>>(event_len.max(1))
            .expect("the event arena's range is allocated for `event_len` slots")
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
                            // A node added under the key of a removed one may lack the port: the
                            // line is then fed by nothing, and its retired wires empty it.
                            if let Some(value) = value {
                                event_feeds.insert(value, line.clone());
                            }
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
                        let ports = port_rates
                            .remove(&process.node)
                            .expect("the rates of each node are made above");
                        calls.push((process.node, tasks.len(), ops.len()));
                        Op::Process(Call {
                            key: process.node,
                            node: Arc::clone(
                                nodes
                                    .get(&process.node)
                                    .expect("each node's state is checked above"),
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
                        sent: delay.sent,
                        output: event_value(delay.output),
                    },
                });
                // A line is fed right after the operation that writes its value, before any tap (V2).
                for value in operation.writes::<AudioSignal>() {
                    if let Some((ring, _)) = audio_feeds.get(&value) {
                        ops.push(Op::FeedAudio {
                            value: audio_value(value),
                            ring: Arc::clone(ring),
                        });
                    }
                }
                for value in operation.writes::<EventSignal>() {
                    if let Some((list, length)) = event_feeds.get(&value) {
                        ops.push(Op::FeedEvents {
                            value: event_value(value),
                            list: Arc::clone(list),
                            length: *length,
                            plan: generation,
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
        let event_lists = event_lines
            .values()
            .map(|(list, _)| Arc::clone(list))
            .collect();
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
            event_lists,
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
    /// Takes over from `old` at its adoption in the block at `start`: each event port's rate window
    /// carries the frames the same port of `old` kept, and each event list takes what the list it
    /// replaces holds. An event a list cannot keep is counted in `lost`.
    pub(crate) fn adopt(&self, old: &Self, start: u64, lost: &SharedCounter<u64>) {
        for list in &*self.event_lists {
            list.adopt(start, lost);
        }
        self.carry_rates_from(old);
    }

    fn carry_rates_from(&self, old: &Self) {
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
    /// # Errors
    ///
    /// The instance itself, untouched, if `memory` is not the memory it was built from: to free in
    /// its own.
    pub fn free(self, memory: &mut Memory) -> Result<(), Box<Self>> {
        if !(memory.owns(self.audio.allocation()) && memory.owns(self.events.allocation())) {
            return Err(Box::new(self));
        }
        let audio = memory.free(self.audio.into_buffer().into_allocation());
        let events = memory.free(self.events.into_buffer().into_allocation());
        debug_assert!(
            audio.is_ok() && events.is_ok(),
            "both ranges are this memory's"
        );
        Ok(())
    }
}

/// What a line of a new plan takes: its ring or list as it is, or a new one of a capacity after the
/// one before it.
enum LinePlan<T> {
    Keep(Arc<T>),
    Grow(usize, Option<Arc<T>>),
}

/// Why [`Instance::new`] made no instance. Nothing of the memory is taken then.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BuildError {
    /// The plan has a node whose state the caller did not give.
    #[error("the plan has node {0}, but no state was given for it")]
    MissingNode(NodeKey),
    /// A buffer of the plan, for the largest block, is larger than an address counts.
    #[error("a buffer of the plan is larger than an address counts")]
    TooLarge(#[source] Option<LayoutError>),
    /// An event port's rate ring is larger than memory gives.
    #[error(transparent)]
    Ring(#[from] RingTooLarge),
    /// The memory could not give a range.
    #[error(transparent)]
    Alloc(#[from] AllocError),
}

/// `a · b`, or [`BuildError::TooLarge`] past what a `usize` counts.
fn product(a: usize, b: usize) -> Result<usize, BuildError> {
    a.checked_mul(b).ok_or(BuildError::TooLarge(None))
}

/// The layout of `len` values of `T`, or [`BuildError::TooLarge`].
fn array<T>(len: usize) -> Result<Layout, BuildError> {
    Layout::array::<T>(len).map_err(|error| BuildError::TooLarge(Some(error)))
}
