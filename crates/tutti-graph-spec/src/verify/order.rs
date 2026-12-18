//! Check 2: every read comes after its write.

use super::{Dataflow, ValueAccess, VerifyError};
use crate::signal::{AudioSignal, EventSignal, SignalKind};

/// Check 2: every read comes after its write, in an earlier stage or earlier in the same task.
pub(super) fn check_order(dataflow: &Dataflow) -> Result<(), VerifyError> {
    check_every_reader_runs_after_its_writer::<AudioSignal>(dataflow, &dataflow.audio)?;
    check_every_reader_runs_after_its_writer::<EventSignal>(dataflow, &dataflow.events)
}

/// Checks that the writer of each value of signal `K` is in an earlier stage than each reader, or
/// is listed earlier in the reader's task.
fn check_every_reader_runs_after_its_writer<K: SignalKind>(
    dataflow: &Dataflow,
    access: &ValueAccess<K>,
) -> Result<(), VerifyError> {
    for value in access.values() {
        let writer = access.writer_of(value);
        for &reader in access.readers_of(value) {
            let in_earlier_stage = dataflow.stage_of(writer) < dataflow.stage_of(reader);
            let earlier_in_same_task = writer.task == reader.task && writer.index < reader.index;
            if !in_earlier_stage && !earlier_in_same_task {
                return Err(VerifyError::ReadBeforeWrite {
                    signal: K::SIGNAL,
                    value: value.get(),
                    writer,
                    reader,
                });
            }
        }
    }
    Ok(())
}
