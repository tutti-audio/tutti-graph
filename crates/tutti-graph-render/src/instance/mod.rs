//! [`Instance`], a verified plan with its memory and every record its operations need, built on the
//! control side.
//!
//! [`Instance::new`] is a pipeline of steps, each one function or type of a submodule:
//! `operations`, `lines` and `values`.
//!
//! 1. [`event_port_states`] checks every node has a state and makes the rate of each event port.
//! 2. [`ArenaSizes`] sizes the audio and event arenas.
//! 3. [`LinePlans`] decides, for each delay line, to keep the ring or list of the instance before
//!    or to grow a new one, and builds the lines from the memory taken for them.
//! 4. [`Values`] resolves a value id to its region of memory and its cell.
//! 5. [`LineFeeds`] finds the value each line is fed from.
//! 6. [`OperationBuilder`] builds the operations of every task, and [`schedule`] the task schedule.

mod arenas;
mod lines;
mod operations;
mod values;

pub(crate) use self::arenas::Arenas;
use self::lines::LinePlans;
use self::operations::{BuiltOperations, LineFeeds, OperationBuilder, event_port_states, schedule};
use self::values::{ArenaSizes, Values};
use crate::line::{EventList, LineStorage};
use crate::node::NodeHandle;
use crate::release::{Release, Releases};
use crate::renderer::Control;
use crate::value::AudioIn;
use core::alloc::Layout;
use core::alloc::LayoutError;
use std::collections::BTreeMap;
use std::sync::Arc;
use tutti_buffers::{Float, MaxBlock};
use tutti_events::Timed;
use tutti_graph_memory::{AllocError, Allocation, Memory};
use tutti_graph_node::RingTooLarge;
use tutti_graph_pool::Schedule;
use tutti_graph_spec::{NodeKey, Plan};
use tutti_rt_metrics::SharedCounterWriter;
use tutti_rt_notify::Notifier;
use tutti_rt_scope::ControlDrop;
use tutti_rt_seqlock::Generation;
use tutti_ump::Ump;

/// A compiled graph made ready to play: a [`Plan`] with its memory.
///
/// A plan says what to compute and in what order. An instance adds the memory for every signal and
/// delay, and looks up everything in advance, so the audio thread looks nothing up.
///
/// Build one on an ordinary thread with [`new`](Self::new), and send it with
/// [`Control::send`](crate::Control::send). The renderer gives the replaced one back; free it with
/// [`free`](Self::free). One that is only dropped keeps its memory taken.
///
/// # Examples
///
/// See the [crate's quick start](crate#quick-start) for an example.
#[must_use = "an instance holds ranges of the memory: give them back with `Instance::free`"]
pub struct Instance<F: Float> {
    plan: Plan,
    generation: Generation,
    pub(crate) schedule: Schedule,
    /// The operations of each task, and where each node's call is.
    pub(crate) operations: BuiltOperations<F>,
    /// The memory of the values and what says what each holds.
    pub(crate) arenas: Arenas<F>,
    /// The graph's outputs and what each reads.
    pub(crate) outputs: Box<[Output]>,
    /// The event lists of the plan, which take what the lists they replace hold at adoption.
    event_lists: Box<[Arc<EventList>]>,
    /// The releases of the wires the commit of this instance, or an earlier one whose wires still
    /// drain, removed.
    pub(crate) releases: Releases,
    /// The frames of the largest block the instance is built for.
    max_block: MaxBlock,
    /// Each is notified once, when the renderer takes this instance.
    pub(crate) commit_notifiers: Box<[Notifier]>,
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
            .field("tasks", &self.operations.tasks.len())
            .finish_non_exhaustive()
    }
}

impl<F: Float> Instance<F> {
    /// Makes `plan` ready to play on the renderer whose control end is `control`.
    ///
    /// `generation` is a ticket you choose. Each one must be later than the last, as
    /// [`Generation::next`] makes it, or [`Metrics::running`](crate::Metrics::running) does not
    /// show it once the renderer plays this instance. `nodes` holds the state of each node of the
    /// plan, each prepared for [`Control::config`]. Signals and delays take their space from
    /// `memory`.
    ///
    /// # Delays across a change
    ///
    /// `lines` holds the delay lines (buffers that play sound later) of the instances before this
    /// one. A line that is still long enough keeps its contents. One that must be longer gets a
    /// larger buffer, which reads older frames from the old one, so nothing stored is lost. A new
    /// line, or an audio line with a new number of channels, starts silent.
    ///
    /// Likewise each event output keeps count of what it sent lately, so it does not exceed its
    /// rate across the change. A new node starts fresh.
    ///
    /// # Errors
    ///
    /// Nothing is taken from `memory`, and `lines` is unchanged, on an error:
    ///
    /// - [`BuildError::MissingNode`] if `nodes` lacks a node of the plan.
    /// - [`BuildError::TooLarge`] if a buffer would be larger than an address can count.
    /// - [`BuildError::Ring`] if an event output's rate needs more room than can be had.
    /// - [`BuildError::Alloc`] if `memory` cannot give the space.
    ///
    /// # Examples
    ///
    /// See the [crate's quick start](crate#quick-start) for an example.
    pub fn new(
        plan: Plan,
        control: &Control<F>,
        nodes: &BTreeMap<NodeKey, NodeHandle<F>>,
        lines: &mut LineStorage<F>,
        memory: &mut Memory,
        generation: Generation,
    ) -> Result<Self, BuildError> {
        let draft = plan.draft();
        let config = control.config();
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

        let feeds = LineFeeds::new(draft, &built_lines);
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
        let event_lists = built_lines.event_lists();
        built_lines.store_in(lines);
        Ok(Self {
            event_lists,
            _control: ControlDrop::new(),
            releases: Releases::default(),
            commit_notifiers: Box::default(),
            max_block: config.max_block(),
            plan,
            generation,
            schedule,
            operations,
            arenas: Arenas {
                audio,
                events,
                silence,
                flags,
                block,
            },
            outputs,
        })
    }

    /// Tells the instance which event wires were removed while their source node stays.
    ///
    /// The source then gets one last call,
    /// [`Processor::release`](tutti_graph_node::Processor::release), to end what it started, such
    /// as sounding notes. That happens in one more block of the old instance. Call this before
    /// [`Control::send`](crate::Control::send).
    ///
    /// # Errors
    ///
    /// Returns [`BuildError::Ring`] if a releasing output's rate needs more room than can be had.
    /// The instance then keeps what it had.
    ///
    /// # Examples
    ///
    /// Giving an instance no removed wires changes nothing, and `tutti-graph` calls this on every
    /// commit:
    ///
    /// ```
    /// # use std::collections::BTreeMap;
    /// # use tutti_graph_memory::Memory;
    /// # use tutti_graph_node::RenderConfig;
    /// # use tutti_graph_plan::{Weights, compile};
    /// # use tutti_graph_pool::ThreadPoolBuilder;
    /// # use tutti_graph_render::{Instance, LineStorage, Renderer};
    /// # use tutti_graph_spec::{Lifetimes, Topology};
    /// # use tutti_rt_seqlock::Generation;
    /// # let pool = ThreadPoolBuilder::new().build()?;
    /// # let (_renderer, control, _log) = Renderer::<f32>::new(pool, RenderConfig::default(), 64);
    /// # let (mut memory, mut lines) = (Memory::new(), LineStorage::new());
    /// # let plan = compile(&Topology::new(), &Lifetimes::new(), &Weights::default())?;
    /// // An instance of an empty graph, built as in the crate's quick start.
    /// let mut instance = Instance::new(
    ///     plan, &control, &BTreeMap::new(), &mut lines, &mut memory, Generation::new(1),
    /// )?;
    /// instance.set_releases(Vec::new())?;
    /// assert!(instance.free(&mut memory).is_ok());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn set_releases(&mut self, releases: Vec<Release>) -> Result<(), BuildError> {
        self.releases = Releases::new(releases, self.max_block).map_err(BuildError::Ring)?;
        Ok(())
    }

    /// Has each of `notifiers` notified once, when the renderer takes this instance and before it
    /// plays it. The audio thread notifies them, which neither locks nor allocates.
    ///
    /// # Examples
    ///
    /// See the [crate's quick start](crate#quick-start) for an example.
    pub fn set_commit_notifiers(&mut self, notifiers: Box<[Notifier]>) {
        self.commit_notifiers = notifiers;
    }

    /// Takes over from `old`, the instance this one replaces, at its adoption in the block at
    /// `start`. Each event list takes what the list it replaces holds, and an event a list cannot
    /// keep is counted in `lost`. Each event port's rate window carries the frames the same port of
    /// `old` kept, so a port's window spans the swap; a node `old` did not have, by its state and
    /// not its key, starts with empty rates.
    ///
    /// Runs on the audio thread at adoption: it allocates nothing, and its work is bounded by the
    /// calls and ports of the two instances.
    pub(crate) fn adopt(&self, old: &Self, start: u64, lost: &SharedCounterWriter<u64>) {
        for list in &*self.event_lists {
            list.adopt(start, lost);
        }
        self.operations.carry_rates_from(&old.operations);
    }

    /// Returns the plan that this instance runs.
    #[must_use]
    pub const fn plan(&self) -> &Plan {
        &self.plan
    }

    /// Returns the ticket that the instance was built with.
    #[must_use]
    pub const fn generation(&self) -> Generation {
        self.generation
    }

    /// Gives the instance's space back to `memory`, the one it was built from.
    ///
    /// # Errors
    ///
    /// Returns the instance itself, untouched, if `memory` is not the one it was built from.
    ///
    /// # Examples
    ///
    /// See the [crate's quick start](crate#quick-start) for an example.
    pub fn free(self, memory: &mut Memory) -> Result<(), Box<Self>> {
        if !self.arenas.is_in(memory) {
            return Err(Box::new(self));
        }
        self.arenas.free(memory);
        Ok(())
    }
}

/// The error of [`Instance::new`]. No memory is taken.
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BuildError {
    /// No state was given for a node of the plan.
    #[error("the plan has node {0}, but no state was given for it")]
    MissingNode(NodeKey),
    /// A buffer for the largest block would be larger than an address can count.
    #[error("a buffer of the plan is larger than an address counts")]
    TooLarge(#[source] Option<LayoutError>),
    /// An event output's rate needs more room than can be had.
    #[error(transparent)]
    Ring(#[from] RingTooLarge),
    /// The memory had no room.
    #[error(transparent)]
    Alloc(#[from] AllocError),
}

/// The ranges `memory` gave an instance, one for each layout in the order the layouts were asked:
/// the audio arena, the event arena, then the lines `LinePlans` grows.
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
