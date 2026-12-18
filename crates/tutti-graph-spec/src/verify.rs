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
use crate::plan::Draft;
use crate::program::OperationId;
use crate::signal::Signal;

pub use error::VerifyError;

/// Checks `draft` against `graph`: well-formedness, then order, then storage, then timing.
pub(crate) fn check(graph: &Graph, draft: &Draft) -> Result<(), VerifyError> {
    let draft_index = form::check_form(graph, draft)?;
    order::check_order(&draft_index)?;
    storage::check_storage(draft, &draft_index)?;
    timing::check_timing(graph, draft)
}

/// What the first check learns and the other two use.
struct DraftIndex {
    /// The stage of each task.
    stage_of: Vec<usize>,
    /// How many stages the draft has.
    stages: usize,
    /// How many audio values there are: events are numbered after them in one list.
    audio_values: usize,
    /// The writer of each value, audio first.
    writer: Vec<OperationId>,
    /// Every read of a value by an op, with the reader.
    reads: Vec<(usize, OperationId)>,
    /// The values the outputs read.
    output_values: Vec<usize>,
}

impl DraftIndex {
    /// The position of the value `id` of `signal` in the one list of values.
    fn index(&self, signal: Signal, id: u32) -> usize {
        match signal {
            Signal::Audio => id as usize,
            Signal::Event => self.audio_values + id as usize,
        }
    }

    /// The signal and the id of the value at `index` in the one list of values.
    fn value(&self, index: usize) -> (Signal, u32) {
        let (signal, base) = if index < self.audio_values {
            (Signal::Audio, 0)
        } else {
            (Signal::Event, self.audio_values)
        };
        (signal, u32::try_from(index - base).unwrap_or(u32::MAX))
    }
}
