//! The verifier: the checks that alone make a [`VerifiedPlan`].
//!
//! It derives every access from the program and the schedule inside the plan and reads the `Graph`
//! only for the declarations, the keys and the wires. It shares no code with the compiler that
//! builds plans.

mod error;
mod form;
mod order;
mod storage;

use crate::graph::Graph;
use crate::kind::ValueKind;
use crate::plan::Plan;

pub use error::{OpAt, ValueRef, VerifyError};

/// A plan the verifier accepted.
///
/// Its only constructor is [`verify`](Self::verify): there is no `From`, `Default` or `Deserialize`,
/// and the plan inside is offered only by reference. Any `VerifiedPlan` that exists has passed the
/// three checks, whichever code built the plan.
///
/// When it is accepted, every id is in range; every value has one writer; the program has one
/// `Process` for each node of the `Graph`; every port's size, and every buffer's, agrees with the
/// declarations; every read follows its write by the schedule's own order; and values that share a
/// buffer have disjoint stage intervals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedPlan(Plan);

impl VerifiedPlan {
    /// Checks `plan` against `graph` and wraps it if every check holds.
    ///
    /// The checks run in order and the first to fail is the error: well-formedness, then order, then
    /// storage. Ordering and storage are decided from the schedule's stages alone: a task's stage is
    /// the position of its group in the schedule, and a value is live from the stage of its writer
    /// to the last stage of a reader, or to one past the last stage if it is an output's value.
    /// Time is linear in the size of the plan.
    ///
    /// # Errors
    ///
    /// [`VerifyError`], naming the check that failed and the ops or values involved.
    pub fn verify(graph: &Graph, plan: Plan) -> Result<Self, VerifyError> {
        let facts = form::well_formed(graph, &plan)?;
        order::ordered(&facts)?;
        storage::stored(&plan, &facts)?;
        Ok(Self(plan))
    }

    /// The plan.
    #[must_use]
    pub const fn plan(&self) -> &Plan {
        &self.0
    }
}

/// What the first check learns and the other two use.
struct Facts {
    /// The stage of each task.
    stage_of: Vec<usize>,
    /// How many stages the schedule has.
    stages: usize,
    /// How many audio values there are: events are numbered after them in one list.
    audio_values: usize,
    /// The writer of each value, audio first.
    writer: Vec<OpAt>,
    /// Every read of a value by an op, with the reader.
    reads: Vec<(usize, OpAt)>,
    /// The values the outputs read.
    output_values: Vec<usize>,
}

impl Facts {
    fn index(&self, value: ValueRef) -> usize {
        match value.kind {
            ValueKind::Audio => value.id as usize,
            ValueKind::Event => self.audio_values + value.id as usize,
        }
    }

    fn value(&self, index: usize) -> ValueRef {
        let (kind, base) = if index < self.audio_values {
            (ValueKind::Audio, 0)
        } else {
            (ValueKind::Event, self.audio_values)
        };
        ValueRef {
            kind,
            id: u32::try_from(index - base).unwrap_or(u32::MAX),
        }
    }
}
