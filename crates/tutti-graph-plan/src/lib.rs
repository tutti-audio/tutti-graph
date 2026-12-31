//! Turns an audio graph into a plan of work: what to compute, in what order, and in which memory.
//!
//! An audio graph is nodes (which make or change sound) joined by wires. Before it can play,
//! something has to decide which nodes can be computed at the same time and where each signal is
//! kept. That is this crate's one job, done on an ordinary thread.
//!
//! Most programs use
//! [`tutti-graph`](https://github.com/tutti-audio/tutti-graph/tree/main/crates/tutti-graph), which
//! calls this crate at every commit. Use it directly to make plans for a renderer of your own, or
//! to look into them.
//!
//! # Quick start
//!
//! Describe a graph, then compile it:
//!
//! ```
//! use tutti_graph_plan::tutti_buffers::{ChannelCount, ChannelMap};
//! use tutti_graph_plan::tutti_graph_node::Declaration;
//! use tutti_graph_plan::{Weights, compile};
//! use tutti_graph_plan::tutti_graph_spec::{Lifetimes, NodeKey, Port, Topology, Wire};
//!
//! // A graph: a stereo source wired to an output.
//! let mut topology = Topology::new();
//! let mut source = Declaration::new();
//! let from = source.audio_output(ChannelMap::STEREO);
//! topology.add_node(NodeKey::new(1), source)?;
//! let to = topology.add_output(NodeKey::new(2), ChannelMap::STEREO)?;
//! topology.connect(Wire::audio(Port::new(NodeKey::new(1), from), to))?;
//!
//! // No earlier plans (`Lifetimes`), and no timings of the nodes (`Weights`).
//! let plan = compile(&topology, &Lifetimes::new(), &Weights::default())?;
//! // Inputs with no wire read a shared buffer of silence, as wide as the widest port.
//! assert_eq!(plan.silence_width(), ChannelCount::STEREO);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # What do you want to do?
//!
//! - **Get a plan that is safe to play.** [`compile`] makes one and checks it.
//! - **Look at a plan before it is checked.** [`draft`].
//! - **Favor the longest chain of work.** Give the measured times of nodes as [`Weights`].
//!
//! # What a plan depends on
//!
//! Equal inputs give equal plans. The [`Weights`] change only the priorities of the tasks, never
//! the tasks, their order of dependence or the memory.
//!
//! A plan counts audio in channels and events in slots, so it holds for blocks of any length. No
//! limit on memory is checked beyond what an address can count: keeping a graph within bounds is up
//! to the caller.
//!
//! # Re-exports
//!
//! The crates whose types appear here are re-exported: [`tutti_graph_spec`],
//! [`tutti_graph_node`] and [`tutti_buffers`].
//!
//! # Crate features
//!
//! None. The crate needs the standard library and native 64-bit atomics. It does no input or
//! output, starts no thread and has no `unsafe` code.
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-graph-plan needs native 64-bit atomics: it plans a running graph, which shares \
     its progress with other threads. There is no pure form of the graph: call the \
     processors of tutti-dsp on tutti-buffers views."
);

mod chains;
mod error;
mod lower;
mod order;
mod place;
mod reach;
mod tasks;
mod weights;

pub use error::CompileError;
pub use weights::Weights;

// The crates whose types and traits appear in the signatures above.
/// The channel counts and layouts.
pub use tutti_buffers;
/// The declarations of the nodes, and their rates.
pub use tutti_graph_node;
/// The topology a plan is made from, and the plan itself.
pub use tutti_graph_spec;

use chains::maximal_chains;
use lower::lower;
use order::prioritized_task_graph;
use place::place;
use reach::Reach;
use tasks::{Dependencies, GroupEdges};
use tutti_graph_spec::{Draft, Lifetimes, Plan, Program, Signal, Topology, ValueSizes};

/// Returns the plan of `topology` before it is checked.
///
/// A [`Draft`] is what [`compile`] hands to [`Plan::verify`]. Use it to inspect or test the work a
/// graph turns into. To play a graph, use [`compile`].
///
/// `lifetimes` says since which commit each event wire is connected, and which removed wires still
/// have events on the way. Those still delay and count. `weights` sets the priority of each task.
///
/// # Errors
///
/// - [`CompileError::EventRateSaturated`] if an event rate grew past what a `u64` counts.
/// - [`CompileError::TooManyValues`] if there are more signals of one kind than a `u32` counts.
/// - [`CompileError::TooManyNodes`] if there are more nodes and outputs than a `u32` counts.
/// - [`CompileError::ArenaTooLarge`] if the signals of one kind need more memory than a `u32`
///   counts.
///
/// # Examples
///
/// ```
/// use tutti_graph_plan::{Weights, draft};
/// use tutti_graph_spec::{Lifetimes, Topology};
///
/// // A graph with nothing in it has no work to do.
/// let draft = draft(&Topology::new(), &Lifetimes::new(), &Weights::default())?;
/// assert!(draft.program.outputs.is_empty());
/// # Ok::<(), tutti_graph_plan::CompileError>(())
/// ```
pub fn draft(
    topology: &Topology,
    lifetimes: &Lifetimes,
    weights: &Weights,
) -> Result<Draft, CompileError> {
    // Lowering turns each node and output into a group of operations. A port with no wire reads
    // silence, one wire reads its source (or a delay of it), several read their sum, and the delays
    // of draining wires come after. A delayed output reads a delay of the sum of its wires, even of
    // one. An in-place port changes its input when nothing else reads it, and a copy otherwise. Chains of groups with one edge between them become one task. The task
    // graph keeps the transitive reduction of the edges the data needs and ranks each task by the
    // weight of the heaviest path from it to the end. Placement then gives every value an offset,
    // best fit, longest first, among the values it may be live with, so memory is reused along
    // the order of the task graph and no edge is added for it. The verifier shares no code with
    // any of this.
    let timing = topology.timing();
    let rates = topology.event_rates(lifetimes);
    if let Some(node) = rates.first_saturated() {
        return Err(CompileError::EventRateSaturated { node });
    }
    let lowering = lower(
        topology,
        &timing,
        &rates,
        lifetimes,
        topology.topological_order(),
    );
    // Ids of values and tasks are `u32`; a task holds one or more groups.
    for (signal, values) in [
        (Signal::Audio, lowering.audio_widths.len()),
        (Signal::Event, lowering.event_rates.len()),
    ] {
        if u32::try_from(values).is_err() {
            return Err(CompileError::TooManyValues { signal, values });
        }
    }
    if u32::try_from(lowering.groups.len()).is_err() {
        return Err(CompileError::TooManyNodes {
            nodes: lowering.groups.len(),
        });
    }
    // An arena is never longer than its values side by side, so values that fit side by side fit any
    // placement.
    let audio = total(
        lowering
            .audio_widths
            .iter()
            .map(|width| width.count() as u64),
    );
    let events = total(lowering.event_rates.iter().map(|rate| rate.get()));
    for (signal, units) in [(Signal::Audio, audio), (Signal::Event, events)] {
        if u32::try_from(units).is_err() {
            return Err(CompileError::ArenaTooLarge { signal, units });
        }
    }
    let edges = GroupEdges::new(&lowering);
    let chains = maximal_chains(&edges);
    let dependencies = Dependencies::new(&lowering, &edges, &chains);
    let reach = Reach::new(&dependencies.successors_by_index());
    let tasks = prioritized_task_graph(dependencies, &reach, weights);
    // The task graph's edges reach what the dependencies reach, so `reach` is the reachability of `tasks`.
    let storage = place(&lowering, &tasks, &reach);
    let program = Program::new(
        ValueSizes::new(lowering.audio_widths.iter().copied()),
        ValueSizes::new(lowering.event_rates.iter().copied()),
        lowering.outputs.iter().copied(),
    );
    Ok(Draft::new(program, tasks, storage))
}

/// The sum of `units`, stopping at `u64::MAX`.
fn total(units: impl Iterator<Item = u64>) -> u64 {
    units.fold(0, u64::saturating_add)
}

/// Returns a checked plan for `topology`, ready to be played.
///
/// It makes a [`draft`] and checks it with [`Plan::verify`], a separate piece of code. The same
/// arguments always give the same plan, and nothing is carried over from an earlier call.
///
/// # Errors
///
/// Returns each error of [`draft`], and [`CompileError::Verify`] if the check rejects the draft,
/// which would be a bug in this crate.
///
/// # Examples
///
/// See the [crate's quick start](crate#quick-start) for an example.
pub fn compile(
    topology: &Topology,
    lifetimes: &Lifetimes,
    weights: &Weights,
) -> Result<Plan, CompileError> {
    Ok(Plan::verify(
        topology,
        lifetimes,
        draft(topology, lifetimes, weights)?,
    )?)
}

// The README's example, compiled as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
