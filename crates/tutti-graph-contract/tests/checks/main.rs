//! The checks of the contract against nodes that break one rule each, and against a node that
//! breaks none: a check that cannot fail checks nothing.

mod catches;
mod emit;
mod events;
mod gate;
mod in_place;
mod packets;
mod passes;
mod probe;
mod proves;
mod reviewed;
mod rules;
mod sinks;

/// The test binary of a node installs this, for the check that `process` allocates nothing.
#[global_allocator]
static ALLOCATOR: tutti_graph_contract::Counting = tutti_graph_contract::Counting;

/// What a check gave, or its failure as a panic, in the words an author reads.
pub(crate) fn pass<T>(result: Result<T, tutti_graph_contract::Failure>) -> T {
    result.unwrap_or_else(|failure| panic!("{failure}"))
}
