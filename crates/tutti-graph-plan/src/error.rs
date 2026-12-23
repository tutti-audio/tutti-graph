//! Why a graph was not compiled to a plan.

use tutti_graph_spec::{NodeKey, Signal, VerifyError};

/// Why [`compile`](crate::compile) made no plan. The caller keeps the plan it has.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Hash)]
#[non_exhaustive]
pub enum CompileError {
    /// An event port's rate saturated: a chain of relative rates multiplied it past `u64`. No value
    /// can hold it.
    #[error("an event port of node {node} has a rate too large for any buffer")]
    EventRateSaturated {
        /// The smallest key of a node with such a port.
        node: NodeKey,
    },
    /// The graph lowers to more values of one signal than a `u32` counts.
    #[error("the graph has {values} {signal} values, more than a u32 counts")]
    TooManyValues {
        /// The signal.
        signal: Signal,
        /// The values it lowers to.
        values: usize,
    },
    /// The graph has more nodes and outputs together than a `u32` counts.
    #[error("the graph has {nodes} nodes and outputs, more than a u32 counts")]
    TooManyNodes {
        /// Its nodes and outputs.
        nodes: usize,
    },
    /// The values of one signal together need more units than an arena counts: more than `u32::MAX`
    /// planes or event slots.
    #[error("the {signal} values need {units} units, more than an arena counts")]
    ArenaTooLarge {
        /// The signal.
        signal: Signal,
        /// The units they need side by side, stopping at `u64::MAX`.
        units: u64,
    },
    /// The verifier refused the compiler's own draft: a bug of the compiler, refused rather than run.
    #[error("the compiler's draft is not a plan: {0}")]
    Verify(#[from] VerifyError),
}
