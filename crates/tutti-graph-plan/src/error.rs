//! Why a graph was not compiled to a plan.

use tutti_graph_spec::{NodeKey, VerifyError};

/// Why [`compile`](crate::compile) made no plan. The caller keeps the plan it has.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CompileError {
    /// An event port's rate saturated: a chain of relative rates multiplied it past `u64`. No value
    /// can hold it.
    #[error("an event port of node {node} has a rate too large for any buffer")]
    EventRateSaturated {
        /// The smallest key of a node with such a port.
        node: NodeKey,
    },
    /// The event values together hold more slots than this target can address.
    #[error("the event values need {slots} slots, more than this target can address")]
    EventMemoryTooLarge {
        /// The slots they need, stopping at `u64::MAX`.
        slots: u64,
    },
    /// The verifier refused the compiler's own draft: a bug of the compiler, refused rather than run.
    #[error("the compiler's draft is not a plan: {0}")]
    Verify(#[from] VerifyError),
}
