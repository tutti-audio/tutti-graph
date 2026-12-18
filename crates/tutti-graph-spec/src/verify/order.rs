//! Check 2: every read comes after its write.

use super::{Facts, VerifyError};

/// Check 2: every read comes after its write, in an earlier stage or earlier in the same task.
pub(super) fn ordered(facts: &Facts) -> Result<(), VerifyError> {
    for &(value, reader) in &facts.reads {
        let writer = facts.writer[value];
        let before = facts.stage_of[writer.task.get() as usize]
            < facts.stage_of[reader.task.get() as usize]
            || (writer.task == reader.task && writer.op < reader.op);
        if !before {
            return Err(VerifyError::ReadBeforeWrite {
                value: facts.value(value),
                writer,
                reader,
            });
        }
    }
    Ok(())
}
