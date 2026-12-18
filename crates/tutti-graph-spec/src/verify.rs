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
use crate::program::{Operation, OperationId, Program, TaskId, ValueId};
use crate::signal::{AudioSignal, EventSignal, SignalKind};
use core::marker::PhantomData;

pub use error::VerifyError;

/// Checks `draft` against `graph`: well-formedness, then order, then storage, then timing.
pub(crate) fn check(graph: &Graph, draft: &Draft) -> Result<(), VerifyError> {
    let dataflow = form::check_form(graph, draft)?;
    order::check_order(&dataflow)?;
    storage::check_storage(draft, &dataflow)?;
    timing::check_timing(graph, draft)
}

/// The draft's dataflow, which the form check reads from the program and the stages and the order
/// and storage checks use: where each value is written and read, in which stage each task is, and
/// which values the outputs read.
struct Dataflow {
    /// The stage of each task, by `TaskId`.
    stage_of_task: Vec<usize>,
    /// The audio values' writers and readers.
    audio: ValueAccess<AudioSignal>,
    /// The event values' writers and readers.
    events: ValueAccess<EventSignal>,
    /// The audio values the outputs read, one for each output that has a wire.
    output_values: Vec<ValueId<AudioSignal>>,
}

impl Dataflow {
    /// The stage of the task that has `operation`.
    fn stage_of(&self, operation: OperationId) -> usize {
        self.stage_of_task[operation.task.get() as usize]
    }
}

/// The writer and the readers of each value of signal `K`, by [`ValueId`].
struct ValueAccess<K> {
    /// The operation that writes each value.
    writer: Vec<OperationId>,
    /// The operations that read each value, in program order. An operation that reads a value
    /// through two ports is listed twice.
    readers: Vec<Vec<OperationId>>,
    signal: PhantomData<fn() -> K>,
}

impl<K: SignalKind> ValueAccess<K> {
    /// The ids of the values, in order.
    fn values(&self) -> impl Iterator<Item = ValueId<K>> + use<K> {
        (0..self.writer.len()).map(|position| ValueId::new(id_number(position)))
    }

    /// The operation that writes `value`.
    fn writer_of(&self, value: ValueId<K>) -> OperationId {
        self.writer[value.get() as usize]
    }

    /// The operations that read `value`.
    fn readers_of(&self, value: ValueId<K>) -> &[OperationId] {
        &self.readers[value.get() as usize]
    }
}

/// An operation of a program and its id.
struct ProgramOperation<'a> {
    id: OperationId,
    operation: &'a Operation,
}

/// The operations of `program`, in the order they are listed: by task, then by position in the task.
fn program_operations(program: &Program) -> impl Iterator<Item = ProgramOperation<'_>> {
    program
        .tasks
        .iter()
        .enumerate()
        .flat_map(|(task, task_operations)| {
            task_operations
                .operations
                .iter()
                .enumerate()
                .map(move |(index, operation)| ProgramOperation {
                    id: OperationId {
                        task: TaskId::new(id_number(task)),
                        index,
                    },
                    operation,
                })
        })
}

/// The number of an id at `position` in its list.
fn id_number(position: usize) -> u32 {
    u32::try_from(position).unwrap_or(u32::MAX)
}
