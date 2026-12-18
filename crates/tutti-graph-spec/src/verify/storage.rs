//! Check 3: values in one buffer have disjoint stage intervals.

use super::{Facts, VerifyError};
use crate::plan::Plan;
use crate::program::ValueKind;

/// Check 3: values in one buffer have disjoint stage intervals, and none is in the idle buffer.
pub(super) fn stored(plan: &Plan, facts: &Facts) -> Result<(), VerifyError> {
    // The stage interval of each value: from its writer's stage to its last reader's, or to one
    // past the last stage for the value of an output.
    let mut end: Vec<usize> = facts
        .writer
        .iter()
        .map(|w| facts.stage_of[w.task.get() as usize])
        .collect();
    let start = end.clone();
    for &(value, reader) in &facts.reads {
        end[value] = end[value].max(facts.stage_of[reader.task.get() as usize]);
    }
    for &value in &facts.output_values {
        end[value] = facts.stages;
    }

    let buffers: Vec<(ValueKind, u32, usize)> = plan
        .slots
        .audio
        .of_value
        .iter()
        .enumerate()
        .map(|(id, buffer)| (ValueKind::Audio, buffer.get(), id))
        .chain(
            plan.slots
                .events
                .of_value
                .iter()
                .enumerate()
                .map(|(id, buffer)| (ValueKind::Event, buffer.get(), facts.audio_values + id)),
        )
        .collect();

    if let Some(&(_, _, value)) = buffers.iter().find(|&&(_, buffer, _)| buffer == 0) {
        return Err(VerifyError::ValueInIdleBuffer {
            value: facts.value(value),
        });
    }

    let mut order: Vec<(ValueKind, u32, usize, usize)> = buffers
        .into_iter()
        .map(|(kind, buffer, value)| (kind, buffer, start[value], value))
        .collect();
    order.sort_unstable();
    let mut live: Option<(ValueKind, u32, usize)> = None;
    for &(kind, buffer, s, value) in &order {
        if let Some((live_kind, live_buffer, holder)) = live
            && (live_kind, live_buffer) == (kind, buffer)
            && s <= end[holder]
        {
            return Err(VerifyError::SharedBuffer {
                kind,
                buffer,
                first: facts.value(holder),
                second: facts.value(value),
            });
        }
        // The value that ends last in the buffer so far is the one a later value must clear.
        let keeps =
            matches!(live, Some((ls, lr, h)) if (ls, lr) == (kind, buffer) && end[h] >= end[value]);
        if !keeps {
            live = Some((kind, buffer, value));
        }
    }
    Ok(())
}
