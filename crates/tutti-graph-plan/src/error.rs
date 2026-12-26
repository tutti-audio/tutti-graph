//! The error of compiling a graph.

use tutti_graph_spec::{NodeKey, Signal, VerifyError};

/// The error of [`compile`](crate::compile): no plan was made.
///
/// A plan that is already playing is not affected.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Hash)]
#[non_exhaustive]
pub enum CompileError {
    /// An event rate (events per block) grew past `u64`, through a chain of rates that multiply.
    #[error("an event port of node {node} has a rate too large for any buffer")]
    EventRateSaturated {
        /// The smallest key of a node with such an output.
        node: NodeKey,
    },
    /// There are more signals of one kind than a `u32` counts.
    #[error("the graph has {values} {signal} values, more than a u32 counts")]
    TooManyValues {
        /// Audio or events.
        signal: Signal,
        /// How many signals there would be.
        values: usize,
    },
    /// There are more nodes and outputs together than a `u32` counts.
    #[error("the graph has {nodes} nodes and outputs, more than a u32 counts")]
    TooManyNodes {
        /// How many nodes and outputs there are.
        nodes: usize,
    },
    /// The signals of one kind need more memory than a plan can address: more than `u32::MAX`
    /// channels of audio or event slots.
    #[error("the {signal} values need {units} units, more than an arena counts")]
    ArenaTooLarge {
        /// Audio or events.
        signal: Signal,
        /// The channels or slots they need side by side, stopping at `u64::MAX`.
        units: u64,
    },
    /// The check rejected the plan this crate made. This is a bug in this crate.
    #[error("the compiler's draft is not a plan: {0}")]
    Verify(#[from] VerifyError),
}
