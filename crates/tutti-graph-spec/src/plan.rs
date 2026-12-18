//! The plan: a compiled `Graph`, as plain data.

use crate::program::Program;
use crate::slots::Slots;
use tutti_graph_node::Alignment;
use tutti_graph_pool::Schedule;

/// The compiled form of a [`Graph`](crate::Graph): what a block runs, where its values live and in
/// which order its tasks run.
///
/// It is plain data with no behaviour and no sample type. Its fields carry no promise by
/// themselves: [`VerifiedPlan::verify`](crate::VerifiedPlan::verify) is what checks that they agree
/// with one another and with the `Graph`, and the audio side runs only a verified plan.
///
/// The struct is `#[non_exhaustive]`: the compiler builds one with [`new`](Self::new), and a later
/// field is no break for it. The fields stay public to read and to change.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Plan {
    /// The ops, values and delays.
    pub program: Program,
    /// The buffer of each value.
    pub slots: Slots,
    /// Where each stage of the tasks ends.
    pub schedule: Schedule,
    /// The output alignment `A`: the largest arrival over the outputs, the one latency of the
    /// graph. Every output is delayed to it.
    pub alignment: Alignment,
}

impl Plan {
    /// The plan of `program` with its `slots`, run in the order of `schedule`, for the output
    /// alignment `alignment`.
    #[must_use]
    pub const fn new(
        program: Program,
        slots: Slots,
        schedule: Schedule,
        alignment: Alignment,
    ) -> Self {
        Self {
            program,
            slots,
            schedule,
            alignment,
        }
    }
}
