//! [`Instance`], a verified plan with its memory and every record its operations need, built on the
//! control side.
//!
//! [`Instance::new`] is a pipeline of steps, each one function or type of a submodule: `operations`,
//! `lines` and `values`.
//!
//! 1. [`event_port_states`] checks every node has a state and makes the rate of each event port.
//! 2. [`ArenaSizes`] sizes the audio and event arenas.
//! 3. [`LinePlans`] decides, for each delay line, to keep the ring or list of the instance before or
//!    to grow a new one, and builds the lines from the memory taken for them.
//! 4. [`Values`] resolves a value id to its region of memory and its cell.
//! 5. [`Feeds`] finds the value each line is fed from.
//! 6. [`OperationBuilder`] builds the operations of every task, and [`schedule`] the task schedule.

mod lines;
mod operations;
mod values;

use self::lines::LinePlans;
use self::operations::{Feeds, OperationBuilder, event_port_states, schedule};
use self::values::{ArenaSizes, Values};
use crate::line::{EventList, LineStorage};
use crate::node::NodeHandle;
use crate::run::{ResolvedCall, ResolvedOperation};
use crate::value::{AudioIn, Flags};
use core::alloc::Layout;
use core::alloc::LayoutError;
use std::collections::BTreeMap;
use std::sync::Arc;
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_memory::{AllocError, Allocation, Memory, Region, SharedBuffer};
use tutti_graph_node::{Alignment, RenderConfig, RingTooLarge};
use tutti_graph_pool::Schedule;
use tutti_graph_spec::{NodeKey, Plan};
use tutti_rt_metrics::SharedCounter;
use tutti_rt_scope::ControlDrop;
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
    pub(crate) tasks: Box<[Box<[ResolvedOperation<F>]>]>,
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
    /// The graph's outputs and what each reads.
    pub(crate) outputs: Box<[Output]>,
    pub(crate) alignment: Alignment,
    /// Where each node's call is, sorted by key.
    calls: Box<[CallSite]>,
    /// The event lists of the plan, which take what the lists they replace hold at adoption.
    event_lists: Box<[Arc<EventList>]>,
    /// Panics, in a debug build, if the instance is dropped inside a block: the audio side hands
    /// every instance back to the control side whole.
    _control: ControlDrop<Instance<F>>,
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
    operation: usize,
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
    /// plan's lines and releases the rest.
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
        let block = config.max_block().samples().get();
        let sizes = ArenaSizes::new(&plan, block)?;

        let line_plans = LinePlans::new(&plan, lines, block)?;
        let mut layouts = vec![sizes.audio_layout::<F>()?, sizes.event_layout()?];
        layouts.extend(line_plans.layouts()?);
        let ArenaRanges {
            audio: audio_range,
            events: event_range,
            lines: mut line_ranges,
        } = ArenaRanges::split(memory.allocate_all(layouts)?);
        let built_lines = line_plans.materialise(draft, &mut line_ranges);

        let mut values = Values::new(&draft.program, &draft.storage, block);
        let audio = expect_verified(audio_range.into_buffer::<F>(sizes.audio_len.max(1)).ok())
            .into_shared(values.audio_boundaries(&sizes.silence));
        let events = expect_verified(
            event_range
                .into_buffer::<Timed<Ump>>(sizes.event_len.max(1))
                .ok(),
        )
        .into_shared(values.event_boundaries());
        values.place(&audio, &events);
        let silence = audio.region(sizes.silence);

        let feeds = Feeds::new(draft, &built_lines);
        let operations = OperationBuilder {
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
        let flags = values.into_flags();
        let schedule = schedule(draft);
        let alignment = plan.alignment();
        let event_lists = built_lines.event_lists();
        built_lines.store_in(lines);
        Ok(Self {
            calls: operations.calls,
            event_lists,
            _control: ControlDrop::new(),
            plan,
            generation,
            schedule,
            tasks: operations.tasks,
            audio,
            events,
            silence,
            flags,
            block,
            outputs,
            alignment,
        })
    }

    /// The call of `node` in this instance, if it has one.
    fn call_of(&self, node: NodeKey) -> Option<&ResolvedCall<F>> {
        let at = self
            .calls
            .binary_search_by_key(&node, |site| site.key)
            .ok()?;
        let site = self.calls.get(at)?;
        match self.tasks.get(site.task)?.get(site.operation)? {
            ResolvedOperation::Call(call) => Some(call),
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
                port.limiter_mut().copy_from(kept.limiter());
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
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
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

/// The ranges `memory` gave an instance, one for each layout in the order the layouts were asked: the audio
/// arena, the event arena, then the lines `LinePlans` grows.
struct ArenaRanges {
    audio: Allocation,
    events: Allocation,
    lines: std::vec::IntoIter<Allocation>,
}

impl ArenaRanges {
    /// Splits `ranges`, which has the two arenas first.
    fn split(ranges: Vec<Allocation>) -> Self {
        let mut ranges = ranges.into_iter();
        let audio = expect_verified(ranges.next());
        let events = expect_verified(ranges.next());
        Self {
            audio,
            events,
            lines: ranges,
        }
    }
}

/// Unwraps a lookup a verified plan guarantees.
#[track_caller]
#[expect(
    clippy::expect_used,
    reason = "the one place a verified plan's guarantee is unwrapped"
)]
fn expect_verified<T>(value: Option<T>) -> T {
    value.expect("a verified plan names it")
}

/// `left * right`, or [`BuildError::TooLarge`] past what a `usize` counts.
fn checked_product(left: usize, right: usize) -> Result<usize, BuildError> {
    left.checked_mul(right).ok_or(BuildError::TooLarge(None))
}

/// The layout of `len` values of `T`, or [`BuildError::TooLarge`].
fn array_layout<T>(len: usize) -> Result<Layout, BuildError> {
    Layout::array::<T>(len).map_err(|error| BuildError::TooLarge(Some(error)))
}
