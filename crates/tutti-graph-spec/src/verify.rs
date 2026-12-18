//! The verifier: the checks that alone make a [`Plan`](crate::Plan).
//!
//! It derives every access from the program and the stages inside the draft and reads the `Graph`
//! only for the declarations, the keys and the wires. It shares no code with the compiler that
//! builds plans, and its timing check computes its own arrivals.

mod error;
mod form;
mod order;
mod storage;
mod timing;

use crate::graph::Graph;
use crate::kind::ValueKind;
use crate::plan::Draft;
use crate::program::OpId;

pub use error::VerifyError;

/// Checks `draft` against `graph`: well-formedness, then order, then storage, then timing.
pub(crate) fn check(graph: &Graph, draft: &Draft) -> Result<(), VerifyError> {
    let facts = form::well_formed(graph, draft)?;
    order::ordered(&facts)?;
    storage::stored(draft, &facts)?;
    timing::check_timing(graph, draft)
}

/// What the first check learns and the other two use.
struct Facts {
    /// The stage of each task.
    stage_of: Vec<usize>,
    /// How many stages the draft has.
    stages: usize,
    /// How many audio values there are: events are numbered after them in one list.
    audio_values: usize,
    /// The writer of each value, audio first.
    writer: Vec<OpId>,
    /// Every read of a value by an op, with the reader.
    reads: Vec<(usize, OpId)>,
    /// The values the outputs read.
    output_values: Vec<usize>,
}

impl Facts {
    /// The position of the value `id` of `kind` in the one list of values.
    fn index(&self, kind: ValueKind, id: u32) -> usize {
        match kind {
            ValueKind::Audio => id as usize,
            ValueKind::Event => self.audio_values + id as usize,
        }
    }

    /// The kind and the id of the value at `index` in the one list of values.
    fn value(&self, index: usize) -> (ValueKind, u32) {
        let (kind, base) = if index < self.audio_values {
            (ValueKind::Audio, 0)
        } else {
            (ValueKind::Event, self.audio_values)
        };
        (kind, u32::try_from(index - base).unwrap_or(u32::MAX))
    }
}
