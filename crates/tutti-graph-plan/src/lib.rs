#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod cluster;
mod error;
mod lower;
mod order;
mod place;
mod reach;
mod strategy;
mod tasks;
mod weights;

pub use cluster::MaximalChains;
pub use error::CompileError;
pub use lower::{Group, Lowered, LoweredOperation, lower};
pub use order::{CriticalPath, StageLayers, b_levels};
pub use place::{BestFit, SizeClasses};
pub use strategy::{Cluster, Order, Place, PlaceInput, Strategy};
pub use tasks::{Dependencies, GroupEdges};
pub use weights::Weights;

use tutti_graph_spec::{Draft, Graph, Plan, Program, ValueSizes};

/// The draft of `graph`, made by `strategy`, with `weights` for the priorities. It holds for blocks of
/// any length.
///
/// # Errors
///
/// [`CompileError::EventRateSaturated`] when an event port's rate saturated, and
/// [`CompileError::EventMemoryTooLarge`] when the event values together pass what a `usize` counts.
pub fn draft(graph: &Graph, weights: &Weights, strategy: &Strategy) -> Result<Draft, CompileError> {
    let timing = graph.timing();
    let rates = graph.event_rates();
    if let Some(node) = rates.first_saturated() {
        return Err(CompileError::EventRateSaturated { node });
    }
    let lowered = lower(graph, &timing, &rates, &graph.order());
    let slots = lowered
        .events
        .iter()
        .try_fold(0u64, |total, rate| total.checked_add(rate.get()));
    if slots.is_none_or(|slots| usize::try_from(slots).is_err()) {
        return Err(CompileError::EventMemoryTooLarge {
            slots: slots.unwrap_or(u64::MAX),
        });
    }
    let edges = GroupEdges::of(&lowered);
    let chains = strategy.cluster.chains(&edges);
    let dependencies = Dependencies::of(&lowered, &edges, &chains);
    let tasks = strategy.order.order(dependencies, weights);
    let storage = strategy.place.place(&PlaceInput {
        lowered: &lowered,
        tasks: &tasks,
    });
    let program = Program::new(
        ValueSizes::new(lowered.audio.iter().copied()),
        ValueSizes::new(lowered.events.iter().copied()),
        lowered.outputs.iter().copied(),
    );
    Ok(Draft::new(program, tasks, storage))
}

/// The plan of `graph`: its draft, made by `strategy` with `weights` for the priorities, verified.
///
/// A pure function: equal arguments give equal plans, and no state carries from an earlier compile.
///
/// # Errors
///
/// What [`draft`] refuses, and [`CompileError::Verify`] when the verifier refuses the compiler's own
/// draft.
pub fn compile(
    graph: &Graph,
    weights: &Weights,
    strategy: &Strategy,
) -> Result<Plan, CompileError> {
    Ok(Plan::verify(graph, draft(graph, weights, strategy)?)?)
}
