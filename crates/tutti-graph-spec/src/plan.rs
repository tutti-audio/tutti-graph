//! The plan: a compiled `Spec`, as plain data.

use crate::program::Program;
use crate::slots::Slots;
use tutti_graph_node::Alignment;
use tutti_graph_pool::Schedule;

/// The compiled form of a [`Spec`](crate::Spec): what a block runs, where its values live and in
/// which order its tasks run.
///
/// It is plain data with no behaviour and no sample type. Its fields carry no promise by
/// themselves: [`VerifiedPlan::verify`](crate::VerifiedPlan::verify) is what checks that they agree
/// with one another and with the `Spec`, and the audio side runs only a verified plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// The ops, values and delays.
    pub program: Program,
    /// The run of each value.
    pub slots: Slots,
    /// The order and the stages of the tasks.
    pub schedule: Schedule,
    /// The output alignment `A`: the largest arrival over the outputs, the one latency of the
    /// graph. Every output is delayed to it.
    pub alignment: Alignment,
}
