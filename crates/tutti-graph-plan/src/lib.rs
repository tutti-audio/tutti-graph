#![doc = include_str!("../README.md")]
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

use chains::maximal_chains;
use lower::lower;
use order::prioritized_task_graph;
use place::place;
use reach::Reach;
use tasks::{Dependencies, GroupEdges};
use tutti_graph_spec::{Draft, Lifetimes, Plan, Program, Signal, Topology, ValueSizes};

/// The draft of `graph` with the wires `lifetimes` states, with `weights` for the priorities. It holds for blocks of any length.
///
/// # Errors
///
/// [`CompileError::EventRateSaturated`] when an event port's rate saturated,
/// [`CompileError::TooManyValues`] or [`CompileError::TooManyNodes`] when the graph lowers to more
/// values of a signal, or more nodes and outputs, than a `u32` counts, and
/// [`CompileError::ArenaTooLarge`] when the values of a signal together pass what an arena counts.
pub fn draft(
    topology: &Topology,
    lifetimes: &Lifetimes,
    weights: &Weights,
) -> Result<Draft, CompileError> {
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

/// The plan of `graph` with the wires `lifetimes` states: its draft, made with
/// `weights` for the priorities, verified against the same lifetimes.
///
/// A pure function: equal arguments give equal plans, and no state carries from an earlier compile.
///
/// # Errors
///
/// What [`draft`] refuses, and [`CompileError::Verify`] when the verifier refuses the compiler's own
/// draft.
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
