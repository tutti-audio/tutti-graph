//! Check 3: values in one buffer have disjoint stage intervals.

use super::{DraftIndex, VerifyError};
use crate::plan::Draft;
use crate::signal::Signal;

/// Check 3: values in one buffer have disjoint stage intervals.
pub(super) fn check_storage(draft: &Draft, draft_index: &DraftIndex) -> Result<(), VerifyError> {
    // The stage interval of each value: from its writer's stage to its last reader's, or to one
    // past the last stage for the value of an output.
    let mut end: Vec<usize> = draft_index
        .writer
        .iter()
        .map(|w| draft_index.stage_of[w.task.get() as usize])
        .collect();
    let start = end.clone();
    for &(value, reader) in &draft_index.reads {
        end[value] = end[value].max(draft_index.stage_of[reader.task.get() as usize]);
    }
    for &value in &draft_index.output_values {
        end[value] = draft_index.stages;
    }

    let buffers: Vec<(Signal, u32, usize)> = draft
        .audio
        .buffer_of_value
        .iter()
        .enumerate()
        .map(|(id, buffer)| (Signal::Audio, buffer.get(), id))
        .chain(
            draft
                .events
                .buffer_of_value
                .iter()
                .enumerate()
                .map(|(id, buffer)| (Signal::Event, buffer.get(), draft_index.audio_values + id)),
        )
        .collect();

    let mut order: Vec<(Signal, u32, usize, usize)> = buffers
        .into_iter()
        .map(|(signal, buffer, value)| (signal, buffer, start[value], value))
        .collect();
    order.sort_unstable();
    let mut live: Option<(Signal, u32, usize)> = None;
    for &(signal, buffer, s, value) in &order {
        if let Some((live_signal, live_buffer, holder)) = live
            && (live_signal, live_buffer) == (signal, buffer)
            && s <= end[holder]
        {
            return Err(VerifyError::BufferOverlap {
                signal,
                buffer,
                first: draft_index.value(holder).1,
                second: draft_index.value(value).1,
            });
        }
        // The value that ends last in the buffer so far is the one a later value must clear.
        let keeps = matches!(live, Some((ls, lr, h)) if (ls, lr) == (signal, buffer) && end[h] >= end[value]);
        if !keeps {
            live = Some((signal, buffer, value));
        }
    }
    Ok(())
}
