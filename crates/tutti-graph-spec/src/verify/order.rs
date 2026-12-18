//! Check 2: every read comes after its write.

use super::{DraftIndex, VerifyError};

/// Check 2: every read comes after its write, in an earlier stage or earlier in the same task.
pub(super) fn check_order(draft_index: &DraftIndex) -> Result<(), VerifyError> {
    for &(value, reader) in &draft_index.reads {
        let writer = draft_index.writer[value];
        let before = draft_index.stage_of[writer.task.get() as usize]
            < draft_index.stage_of[reader.task.get() as usize]
            || (writer.task == reader.task && writer.index < reader.index);
        if !before {
            let (signal, value) = draft_index.value(value);
            return Err(VerifyError::ReadBeforeWrite {
                signal,
                value,
                writer,
                reader,
            });
        }
    }
    Ok(())
}
