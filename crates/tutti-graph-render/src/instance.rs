//! [`Instance`], a verified plan with its memory and every record its operations need, built on the
//! control side.
//!
//! [`Instance::new`] is a pipeline of steps, each one function or type below it:
//!
//! 1. [`event_port_states`] checks every node has a state and makes the rate of each event port.
//! 2. [`ArenaSizes`] sizes the audio and event arenas.
//! 3. [`LinePlans`] decides, for each delay line, to keep the ring or list of the instance before or
//!    to grow a new one, and builds the lines from the memory taken for them.
//! 4. [`Values`] resolves a value id to its range of memory and its cell.
//! 5. [`Feeds`] finds the value each line is fed from.
//! 6. [`OpBuilder`] builds the operations of every task, and [`schedule`] the task schedule.

use crate::line::{AudioRing, EventList, Kept, LineStorage};
use crate::node::NodeHandle;
use crate::run::{Call, CallState, InPlace, Op};
use crate::value::{AudioIn, AudioValue, EventIn, EventValue};
use core::alloc::Layout;
use core::alloc::LayoutError;
use core::ops::Range;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use tutti_buffers::{ChannelCount, Float};
use tutti_events::Timed;
use tutti_graph_memory::{AllocError, Allocation, Memory, SharedBuffer};
use tutti_graph_node::{
    Alignment, AudioSource, EventPortState, EventRate, EventSource, PortIndex, RenderConfig,
    RingTooLarge,
};
use tutti_graph_pool::{ExclusiveCell, Schedule};
use tutti_graph_spec::{
    AudioLineSource, AudioSignal, Draft, EventSignal, Input, NodeKey, Operation, Plan, Port,
    Process, Program, Sent, Storage, Task, ValueId,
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
    pub(crate) outputs: Box<[Output]>,
    pub(crate) alignment: Alignment,
    /// Where each node's call is, sorted by key.
    calls: Box<[CallSite]>,
    /// The event lists of the plan, which take what the lists they replace hold at adoption.
    event_lists: Box<[Arc<EventList>]>,
}

/// A graph output: the node whose name it carries and the audio it reads.
pub(crate) struct Output {
    pub(crate) node: NodeKey,
    pub(crate) read: AudioIn,
}

/// Where the call of a node is: its task and its position in the task's operations. Sorting by key
/// first lets a lookup by node binary search.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct CallSite {
    key: NodeKey,
    task: usize,
    op: usize,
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
    /// line, or an audio line of a new width, starts silent. The values take two ranges of `memory`,
    /// one for audio and one for events, and each new ring or list its own; `lines` then holds this
    /// plan's lines and retires the rest.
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
        let port_states = event_port_states(&plan, config, nodes)?;
        let block = config.max_block.samples().get();
        let sizes = ArenaSizes::new(&plan, block)?;

        let line_plans = LinePlans::new(&plan, lines, block)?;
        let mut layouts = vec![sizes.audio_layout::<F>()?, sizes.event_layout()?];
        layouts.extend(line_plans.layouts()?);
        // One range for each layout, in order: the two arenas, then the lines `line_plans` grows.
        let mut ranges = memory.allocate_all(layouts)?.into_iter();
        let audio_range = verified(ranges.next());
        let event_range = verified(ranges.next());
        let built_lines = line_plans.materialise(draft, &mut ranges);

        let values = Values::new(&draft.program, &draft.storage, block);
        let audio = verified(audio_range.into_buffer::<F>(sizes.audio_len.max(1)).ok())
            .into_shared(values.audio_boundaries(&sizes.silence));
        let events = verified(
            event_range
                .into_buffer::<Timed<Ump>>(sizes.event_len.max(1))
                .ok(),
        )
        .into_shared(values.event_boundaries());

        let feeds = Feeds::new(draft, &built_lines);
        let ops = OpBuilder {
            plan: &plan,
            nodes,
            values: &values,
            lines: &built_lines,
            feeds: &feeds,
            port_states,
            generation,
        }
        .build(draft);
        let outputs = draft
            .program
            .outputs
            .iter()
            .map(|output| Output {
                node: output.node,
                read: values.audio_read(output.value),
            })
            .collect();
        let schedule = schedule(draft);
        let alignment = plan.alignment();
        let event_lists = built_lines.event_lists();
        built_lines.store_in(lines);
        Ok(Self {
            calls: ops.calls,
            event_lists,
            plan,
            generation,
            schedule,
            tasks: ops.tasks,
            audio,
            events,
            silence: sizes.silence,
            block,
            outputs,
            alignment,
        })
    }

    /// The call of `node` in this instance, if it has one.
    fn call_of(&self, node: NodeKey) -> Option<&Call<F>> {
        let at = self
            .calls
            .binary_search_by_key(&node, |site| site.key)
            .ok()?;
        let site = self.calls.get(at)?;
        match self.tasks.get(site.task)?.get(site.op)? {
            Op::Process(call) => Some(call),
            _ => None,
        }
    }

    /// Takes over from `old`, the instance this one replaces, at its adoption in the block at
    /// `start`. Each event list takes what the list it replaces holds, and an event a list cannot
    /// keep is counted in `lost`. Each event port's rate window carries the frames the same port of
    /// `old` kept, so a port's window spans the swap; a node `old` did not have, by its state and not
    /// its key, starts with empty rates.
    ///
    /// Runs on the audio thread at adoption: it allocates nothing, and its work is bounded by the
    /// calls and ports of the two instances.
    pub(crate) fn adopt(&self, old: &Self, start: u64, lost: &SharedCounter<u64>) {
        for list in &*self.event_lists {
            list.adopt(start, lost);
        }
        self.carry_rates_from(old);
    }

    fn carry_rates_from(&self, old: &Self) {
        for site in &*self.calls {
            let (Some(new), Some(previous)) = (self.call_of(site.key), old.call_of(site.key))
            else {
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

/// Unwraps a lookup a verified plan guarantees.
#[track_caller]
#[allow(
    clippy::expect_used,
    reason = "the one place a verified plan's guarantee is unwrapped"
)]
fn verified<T>(value: Option<T>) -> T {
    value.expect("a verified plan names it")
}

/// The state of each event port of every node of the plan, by node: the rate that checks the port's
/// pushes, with a ring as large as the port's value. Every node's state is checked present here,
/// before any memory is taken.
fn event_port_states<F: Float>(
    plan: &Plan,
    config: &RenderConfig,
    nodes: &BTreeMap<NodeKey, NodeHandle<F>>,
) -> Result<BTreeMap<NodeKey, Box<[EventPortState]>>, BuildError> {
    let draft = plan.draft();
    let mut states = BTreeMap::new();
    for (_, operation) in draft.tasks.operations() {
        let Operation::Process(process) = operation else {
            continue;
        };
        if !nodes.contains_key(&process.node) {
            return Err(BuildError::MissingNode(process.node));
        }
        let events = &process.events;
        // The event outputs come first, then the in-place ports: the order of the node's rates.
        let sizes = events
            .outputs
            .iter()
            .chain(events.in_place.iter().map(|tie| &tie.output))
            .map(|&id| verified(draft.program.events.get(id)));
        let limits = plan.event_rates(process.node).map(|(_, limit)| limit);
        let ports = limits
            .zip(sizes)
            .map(|(limit, size)| {
                EventRate::with_capacity(limit, size, config.max_block).map(EventPortState::new)
            })
            .collect::<Result<Box<[EventPortState]>, _>>()?;
        assert_eq!(
            ports.len(),
            events.outputs.len() + events.in_place.len(),
            "a push limit for each event source of a node"
        );
        states.insert(process.node, ports);
    }
    Ok(states)
}

/// The lengths of the two arenas and the place of the silence buffer in the audio one.
struct ArenaSizes {
    /// The audio arena in samples: the values' planes, then the silence buffer.
    audio_len: usize,
    /// The silence buffer's samples in the audio arena.
    silence: Range<usize>,
    /// The event arena in slots.
    event_len: usize,
}

impl ArenaSizes {
    fn new(plan: &Plan, block: usize) -> Result<Self, BuildError> {
        let storage = &plan.draft().storage;
        let values_len = product(storage.audio.len as usize, block)?;
        let silence_len = product(plan.silence_width().count(), block)?;
        let audio_len = values_len
            .checked_add(silence_len)
            .ok_or(BuildError::TooLarge(None))?;
        Ok(Self {
            audio_len,
            silence: values_len..audio_len,
            event_len: storage.events.len as usize,
        })
    }

    fn audio_layout<F>(&self) -> Result<Layout, BuildError> {
        array::<F>(self.audio_len.max(1))
    }

    fn event_layout(&self) -> Result<Layout, BuildError> {
        array::<Timed<Ump>>(self.event_len.max(1))
    }
}

/// A delay line's ring or list, and the line's length in frames.
struct LineRef<T> {
    shared: Arc<T>,
    length: usize,
}

impl<T> Clone for LineRef<T> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            length: self.length,
        }
    }
}

/// What a line of a new plan takes: the ring or list of the instance before it as it is, or a new
/// one after it.
enum LinePlan<T> {
    Keep(Arc<T>),
    Grow {
        /// Frames of a ring, slots of a list.
        capacity: usize,
        /// The ring or list this one reads from or takes events from, if the line had one.
        older: Option<Arc<T>>,
    },
}

impl<T> LinePlan<T> {
    /// The capacity of the line to build, or `None` for a line kept as it is.
    const fn grown_capacity(&self) -> Option<usize> {
        match self {
            Self::Keep(_) => None,
            Self::Grow { capacity, .. } => Some(*capacity),
        }
    }
}

struct AudioLinePlan<F: Float> {
    source: AudioLineSource,
    length: usize,
    channels: ChannelCount,
    plan: LinePlan<AudioRing<F>>,
}

struct EventLinePlan {
    source: Port<EventSource>,
    length: usize,
    plan: LinePlan<EventList>,
}

/// The built delay lines of a plan.
struct Lines<F: Float> {
    audio: BTreeMap<AudioLineSource, LineRef<AudioRing<F>>>,
    events: BTreeMap<Port<EventSource>, LineRef<EventList>>,
}

impl<F: Float> Lines<F> {
    fn event_lists(&self) -> Box<[Arc<EventList>]> {
        self.events
            .values()
            .map(|line| Arc::clone(&line.shared))
            .collect()
    }

    /// Makes these the lines of `storage`, which retires the lines they replace.
    fn store_in(self, storage: &mut LineStorage<F>) {
        storage.replace(
            self.audio
                .into_iter()
                .map(|(source, line)| (source, line.shared))
                .collect(),
            self.events
                .into_iter()
                .map(|(source, line)| (source, line.shared))
                .collect(),
        );
    }
}

/// For each delay line of a plan, whether it keeps the ring or list of the instance before it or
/// grows a new one.
///
/// [`layouts`](Self::layouts) and [`materialise`](Self::materialise) visit the grown lines in the
/// same order, audio first: the `n`th range taken for the layouts is the `n`th grown line's.
struct LinePlans<F: Float> {
    audio: Vec<AudioLinePlan<F>>,
    events: Vec<EventLinePlan>,
}

impl<F: Float> LinePlans<F> {
    fn new(plan: &Plan, stored: &LineStorage<F>, block: usize) -> Result<Self, BuildError> {
        let audio = plan
            .audio_lines()
            .iter()
            .map(|line| {
                let length = line.length.get();
                let existing = stored.audio.get(&line.source);
                Ok(AudioLinePlan {
                    source: line.source,
                    length,
                    channels: line.size,
                    plan: plan_ring(line.size, length, block, existing)?,
                })
            })
            .collect::<Result<_, BuildError>>()?;
        let events = plan
            .event_lines()
            .iter()
            .map(|line| {
                let length = line.length.get();
                let rate =
                    usize::try_from(line.size.get()).map_err(|_| BuildError::TooLarge(None))?;
                Ok(EventLinePlan {
                    source: line.source,
                    length,
                    plan: plan_list(rate, length, block, stored.events.get(&line.source))?,
                })
            })
            .collect::<Result<_, BuildError>>()?;
        Ok(Self { audio, events })
    }

    /// The layout of each ring and list to grow, audio first.
    fn layouts(&self) -> Result<Vec<Layout>, BuildError> {
        let rings = self.audio.iter().filter_map(|line| {
            let capacity = line.plan.grown_capacity()?;
            Some(
                product(line.channels.count(), capacity)
                    .and_then(|samples| array::<F>(samples.max(1))),
            )
        });
        let lists = self.events.iter().filter_map(|line| {
            let capacity = line.plan.grown_capacity()?;
            Some(array::<Kept>(capacity.max(1)))
        });
        rings.chain(lists).collect()
    }

    /// Builds the lines: a kept one as it is, a grown one over the next of `ranges`, which holds
    /// the ranges [`layouts`](Self::layouts) asked for, in its order.
    fn materialise(self, draft: &Draft, ranges: &mut impl Iterator<Item = Allocation>) -> Lines<F> {
        let audio = self
            .audio
            .into_iter()
            .map(|line| {
                let shared = match line.plan {
                    LinePlan::Keep(ring) => ring,
                    LinePlan::Grow { capacity, older } => {
                        let samples = (line.channels.count() * capacity).max(1);
                        let data = verified(verified(ranges.next()).into_buffer::<F>(samples).ok());
                        AudioRing::new(data, line.channels, capacity, older)
                    }
                };
                (
                    line.source,
                    LineRef {
                        shared,
                        length: line.length,
                    },
                )
            })
            .collect();
        let taps = delay_taps(draft);
        let events = self
            .events
            .into_iter()
            .map(|line| {
                let shared = match line.plan {
                    LinePlan::Keep(list) => list,
                    LinePlan::Grow { capacity, older } => {
                        let kept = verified(
                            verified(ranges.next())
                                .into_buffer::<Kept>(capacity.max(1))
                                .ok(),
                        );
                        let sent = taps.get(&line.source).cloned().unwrap_or_default();
                        EventList::new(kept, capacity, older, line.length, sent.into_boxed_slice())
                    }
                };
                (
                    line.source,
                    LineRef {
                        shared,
                        length: line.length,
                    },
                )
            })
            .collect();
        Lines { audio, events }
    }
}

/// The ring of an audio line of `length` frames and `channels`: the existing one if it is wide and
/// long enough, else a new one that reads the older frames from the existing one when the widths
/// are equal.
///
/// A ring holds the line's length plus the block being fed, so a delay that reaches back `length`
/// frames never reads a slot the feed is overwriting.
fn plan_ring<F: Float>(
    channels: ChannelCount,
    length: usize,
    block: usize,
    existing: Option<&Arc<AudioRing<F>>>,
) -> Result<LinePlan<AudioRing<F>>, BuildError> {
    if let Some(ring) = existing.filter(|ring| ring.fits(channels, length, block)) {
        return Ok(LinePlan::Keep(Arc::clone(ring)));
    }
    let capacity = length
        .checked_add(block)
        .ok_or(BuildError::TooLarge(None))?;
    // Frames are shared only between rings of an equal width.
    let older = existing.filter(|ring| ring.fits(channels, 0, 0));
    Ok(LinePlan::Grow {
        capacity,
        older: older.map(Arc::clone),
    })
}

/// The list of an event line of `length` frames from a source that pushes at most `rate` events a
/// block: the existing one if it is large enough, else a new one that takes the events of the
/// existing one.
///
/// A list holds the events of every block the line spans plus the block being fed, at `rate` events
/// each.
fn plan_list(
    rate: usize,
    length: usize,
    block: usize,
    existing: Option<&Arc<EventList>>,
) -> Result<LinePlan<EventList>, BuildError> {
    let capacity = product(rate, length.div_ceil(block) + 1)?;
    if let Some(list) = existing.filter(|list| list.fits(capacity)) {
        return Ok(LinePlan::Keep(Arc::clone(list)));
    }
    Ok(LinePlan::Grow {
        capacity,
        older: existing.map(Arc::clone),
    })
}

/// For each event line, the plans whose events the delays reading it deliver: a grown list takes
/// only those events of the list it replaces.
fn delay_taps(draft: &Draft) -> BTreeMap<Port<EventSource>, Vec<Sent>> {
    let mut taps: BTreeMap<Port<EventSource>, Vec<Sent>> = BTreeMap::new();
    for (_, operation) in draft.tasks.operations() {
        if let Operation::DelayEvents(delay) = operation {
            taps.entry(delay.line).or_default().push(delay.sent);
        }
    }
    taps
}

/// Resolves value ids to their memory and cells. One cell belongs to each value, so the records of
/// every operation that touches a value share it.
struct Values<'a> {
    program: &'a Program,
    storage: &'a Storage,
    block: usize,
    audio_silent: Vec<Arc<AtomicBool>>,
    event_lens: Vec<Arc<AtomicUsize>>,
}

#[allow(
    clippy::indexing_slicing,
    reason = "a verified plan's value ids are in range of the tables built from it"
)]
impl<'a> Values<'a> {
    fn new(program: &'a Program, storage: &'a Storage, block: usize) -> Self {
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
        }
    }

    /// The samples of an audio value: whole planes of the largest block.
    fn audio_range(&self, id: ValueId<AudioSignal>) -> Range<usize> {
        let start = self.storage.audio.offsets[id.get() as usize] as usize * self.block;
        let channels = verified(self.program.audio.get(id));
        start..start + channels.count() * self.block
    }

    /// The slots of an event value.
    fn event_range(&self, id: ValueId<EventSignal>) -> Range<usize> {
        let start = self.storage.events.offsets[id.get() as usize] as usize;
        let rate = verified(self.program.events.get(id));
        start..start + verified(usize::try_from(rate.get()).ok())
    }

    fn audio(&self, id: ValueId<AudioSignal>) -> AudioValue {
        AudioValue {
            range: self.audio_range(id),
            channels: verified(self.program.audio.get(id)),
            silent: Arc::clone(&self.audio_silent[id.get() as usize]),
        }
    }

    fn events(&self, id: ValueId<EventSignal>) -> EventValue {
        EventValue {
            slots: self.event_range(id),
            len: Arc::clone(&self.event_lens[id.get() as usize]),
        }
    }

    fn audio_read(&self, input: Input<AudioSignal>) -> AudioIn {
        match input {
            Input::Value(id) => AudioIn::Value(self.audio(id)),
            Input::Silence(channels) => AudioIn::Silence(channels),
        }
    }

    fn event_read(&self, input: Input<EventSignal>) -> EventIn {
        match input {
            Input::Value(id) => EventIn::Value(self.events(id)),
            Input::Silence(()) => EventIn::Silence,
        }
    }

    /// The start and end of every audio value and of the silence buffer, which cut the audio arena
    /// into the pieces the operations borrow.
    fn audio_boundaries(&self, silence: &Range<usize>) -> impl Iterator<Item = usize> + '_ {
        let (start, end) = (silence.start, silence.end);
        (0..self.program.audio.len())
            .flat_map(|index| {
                let range = self.audio_range(ValueId::new(index as u32));
                [range.start, range.end]
            })
            .chain([start, end])
    }

    /// The start and end of every event value, which cut the event arena.
    fn event_boundaries(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.program.events.len()).flat_map(|index| {
            let range = self.event_range(ValueId::new(index as u32));
            [range.start, range.end]
        })
    }
}

/// The line each value is fed into: the value a source's port writes, or the sum of an output's
/// wires.
struct Feeds<F: Float> {
    audio: BTreeMap<ValueId<AudioSignal>, LineRef<AudioRing<F>>>,
    events: BTreeMap<ValueId<EventSignal>, LineRef<EventList>>,
}

impl<F: Float> Feeds<F> {
    fn new(draft: &Draft, lines: &Lines<F>) -> Self {
        let mut feeds = Self {
            audio: BTreeMap::new(),
            events: BTreeMap::new(),
        };
        for (_, operation) in draft.tasks.operations() {
            match operation {
                Operation::Process(process) => {
                    feeds.add_audio_of(process, lines);
                    feeds.add_events_of(process, lines);
                }
                Operation::SumAudio(sum) => {
                    if let Some(line) = lines.audio.get(&AudioLineSource::Output(sum.port.node)) {
                        feeds.audio.insert(sum.output, line.clone());
                    }
                }
                _ => {}
            }
        }
        feeds
    }

    /// Feeds each audio line whose source is a port of `process` from the value the port writes.
    fn add_audio_of(&mut self, process: &Process, lines: &Lines<F>) {
        for (source, line) in &lines.audio {
            let AudioLineSource::Source(port) = source else {
                continue;
            };
            if port.node != process.node {
                continue;
            }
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
            self.audio.insert(verified(value), line.clone());
        }
    }

    /// Feeds each event line whose source is a port of `process` from the value the port writes. A
    /// node added under the key of a removed one may lack the port: the line is then fed by
    /// nothing, and its retired wires empty it.
    fn add_events_of(&mut self, process: &Process, lines: &Lines<F>) {
        for (port, line) in &lines.events {
            if port.node != process.node {
                continue;
            }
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
            if let Some(value) = value {
                self.events.insert(value, line.clone());
            }
        }
    }
}

/// The operations of every task and where each node's call is.
struct BuiltOps<F: Float> {
    tasks: Box<[Box<[Op<F>]>]>,
    /// Sorted by key.
    calls: Box<[CallSite]>,
}

/// Builds the operations of the tasks, with every value, line and node state they touch resolved.
struct OpBuilder<'a, F: Float> {
    plan: &'a Plan,
    nodes: &'a BTreeMap<NodeKey, NodeHandle<F>>,
    values: &'a Values<'a>,
    lines: &'a Lines<F>,
    feeds: &'a Feeds<F>,
    /// The event port states of the nodes not yet built, which a node's call takes.
    port_states: BTreeMap<NodeKey, Box<[EventPortState]>>,
    generation: Generation,
}

impl<F: Float> OpBuilder<'_, F> {
    fn build(mut self, draft: &Draft) -> BuiltOps<F> {
        let mut tasks = Vec::with_capacity(draft.tasks.len());
        let mut calls = Vec::new();
        for task in draft.tasks.task_list() {
            let ops = self.task(tasks.len(), task, &mut calls);
            tasks.push(ops);
        }
        calls.sort_unstable();
        BuiltOps {
            tasks: tasks.into_boxed_slice(),
            calls: calls.into_boxed_slice(),
        }
    }

    /// The operations of `task`, the `position`th, each followed by the feeds of the lines it writes.
    /// A node's call is recorded in `calls`.
    fn task(&mut self, position: usize, task: &Task, calls: &mut Vec<CallSite>) -> Box<[Op<F>]> {
        let mut ops = Vec::new();
        for operation in task.operations.iter() {
            if let Operation::Process(process) = operation {
                calls.push(CallSite {
                    key: process.node,
                    task: position,
                    op: ops.len(),
                });
            }
            ops.push(self.operation(operation));
            self.push_feeds(operation, &mut ops);
        }
        ops.into_boxed_slice()
    }

    fn operation(&mut self, operation: &Operation) -> Op<F> {
        let values = self.values;
        match operation {
            Operation::Process(process) => Op::Process(self.call(process)),
            Operation::SumAudio(sum) => Op::SumAudio {
                inputs: sum.inputs.iter().map(|&id| values.audio(id)).collect(),
                output: values.audio(sum.output),
            },
            Operation::SumEvents(sum) => Op::SumEvents {
                inputs: sum.inputs.iter().map(|&id| values.events(id)).collect(),
                output: values.events(sum.output),
            },
            Operation::DuplicateAudio(copy) => Op::DuplicateAudio {
                input: values.audio_read(copy.input),
                output: values.audio(copy.output),
            },
            Operation::DuplicateEvents(copy) => Op::DuplicateEvents {
                input: values.event_read(copy.input),
                output: values.events(copy.output),
            },
            Operation::DelayAudio(delay) => Op::DelayAudio {
                ring: Arc::clone(&verified(self.lines.audio.get(&delay.line)).shared),
                length: delay.length.get(),
                output: values.audio(delay.output),
            },
            Operation::DelayEvents(delay) => Op::DelayEvents {
                list: Arc::clone(&verified(self.lines.events.get(&delay.line)).shared),
                length: delay.length.get(),
                sent: delay.sent,
                output: values.events(delay.output),
            },
        }
    }

    /// The call of a node over its resolved ports.
    fn call(&mut self, process: &Process) -> Call<F> {
        let values = self.values;
        let (audio, events) = (&process.audio, &process.events);
        Call {
            key: process.node,
            node: Arc::clone(verified(self.nodes.get(&process.node))),
            arrival: verified(self.plan.arrival(process.node)),
            audio_inputs: audio.inputs.iter().map(|&i| values.audio_read(i)).collect(),
            audio_outputs: audio.outputs.iter().map(|&o| values.audio(o)).collect(),
            audio_in_place: audio
                .in_place
                .iter()
                .map(|tie| InPlace {
                    input: values.audio(tie.input),
                    output: values.audio(tie.output),
                })
                .collect(),
            event_inputs: events
                .inputs
                .iter()
                .map(|&i| values.event_read(i))
                .collect(),
            event_outputs: events.outputs.iter().map(|&o| values.events(o)).collect(),
            event_in_place: events
                .in_place
                .iter()
                .map(|tie| InPlace {
                    input: values.events(tie.input),
                    output: values.events(tie.output),
                })
                .collect(),
            state: ExclusiveCell::new(CallState {
                ports: verified(self.port_states.remove(&process.node)),
                counted: 0,
            }),
        }
    }

    /// Pushes the feed of each line fed by a value `operation` writes. A line is fed right after the
    /// operation that writes its value, so every delay that reads the line this block finds what the
    /// operation wrote.
    fn push_feeds(&self, operation: &Operation, ops: &mut Vec<Op<F>>) {
        for value in operation.writes::<AudioSignal>() {
            if let Some(line) = self.feeds.audio.get(&value) {
                ops.push(Op::FeedAudio {
                    value: self.values.audio(value),
                    ring: Arc::clone(&line.shared),
                });
            }
        }
        for value in operation.writes::<EventSignal>() {
            if let Some(line) = self.feeds.events.get(&value) {
                ops.push(Op::FeedEvents {
                    value: self.values.events(value),
                    list: Arc::clone(&line.shared),
                    length: line.length,
                    plan: self.generation,
                });
            }
        }
    }
}

/// The schedule of the draft's tasks: each task's priority and the tasks that wait for it.
fn schedule(draft: &Draft) -> Schedule {
    let tasks = draft.tasks.tasks().map(|(id, _)| {
        let priority = verified(draft.tasks.priority().get(id.index())).get();
        let successors = draft
            .tasks
            .successors(id)
            .iter()
            .map(|next| tutti_graph_pool::TaskId::new(next.get()));
        (priority, successors)
    });
    verified(Schedule::from_successors(tasks).ok())
}

/// `a * b`, or [`BuildError::TooLarge`] past what a `usize` counts.
fn product(a: usize, b: usize) -> Result<usize, BuildError> {
    a.checked_mul(b).ok_or(BuildError::TooLarge(None))
}

/// The layout of `len` values of `T`, or [`BuildError::TooLarge`].
fn array<T>(len: usize) -> Result<Layout, BuildError> {
    Layout::array::<T>(len).map_err(|error| BuildError::TooLarge(Some(error)))
}
