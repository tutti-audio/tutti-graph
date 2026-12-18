//! Check 3: values in one buffer have disjoint stage intervals.

use super::{Dataflow, ValueAccess, VerifyError};
use crate::plan::{Buffers, Draft};
use crate::program::ValueId;
use crate::signal::SignalKind;

/// The stages in which a value is live: from the stage of its writer to the stage of its last
/// reader, or to one past the last stage for the value of an output.
#[derive(Clone, Copy)]
struct StageInterval {
    first_stage: usize,
    last_stage: usize,
}

/// Check 3: values in one buffer have disjoint stage intervals.
pub(super) fn check_storage(draft: &Draft, dataflow: &Dataflow) -> Result<(), VerifyError> {
    let num_stages = draft.stages.num_stages();
    check_values_in_one_buffer_have_disjoint_intervals(
        &draft.audio,
        &stage_intervals(
            dataflow,
            &dataflow.audio,
            &dataflow.output_values,
            num_stages,
        ),
    )?;
    check_values_in_one_buffer_have_disjoint_intervals(
        &draft.events,
        &stage_intervals(dataflow, &dataflow.events, &[], num_stages),
    )
}

/// The stage interval of each value of signal `K`, by [`ValueId`]. `output_values` are the values
/// the outputs read.
fn stage_intervals<K: SignalKind>(
    dataflow: &Dataflow,
    access: &ValueAccess<K>,
    output_values: &[ValueId<K>],
    num_stages: usize,
) -> Vec<StageInterval> {
    let mut intervals: Vec<StageInterval> = access
        .values()
        .map(|value| {
            let first_stage = dataflow.stage_of(access.writer_of(value));
            let last_stage = access
                .readers_of(value)
                .iter()
                .map(|&reader| dataflow.stage_of(reader))
                .fold(first_stage, usize::max);
            StageInterval {
                first_stage,
                last_stage,
            }
        })
        .collect();
    for output_value in output_values {
        intervals[output_value.get() as usize].last_stage = num_stages;
    }
    intervals
}

/// Checks that, in each buffer of signal `K`, no value starts in a stage a value that came before
/// it is still live in. `intervals` is by [`ValueId`].
fn check_values_in_one_buffer_have_disjoint_intervals<K: SignalKind>(
    buffers: &Buffers<K>,
    intervals: &[StageInterval],
) -> Result<(), VerifyError> {
    let mut values_of_buffer: Vec<Vec<ValueId<K>>> = vec![Vec::new(); buffers.buffer_sizes.len()];
    for (position, buffer) in buffers.buffer_of_value.iter().enumerate() {
        let value = ValueId::new(u32::try_from(position).unwrap_or(u32::MAX));
        values_of_buffer[buffer.get() as usize].push(value);
    }
    for (buffer, values) in values_of_buffer.iter_mut().enumerate() {
        values.sort_by_key(|value| (intervals[value.get() as usize].first_stage, value.get()));
        // The value that ends last so far: the one a later value must start after.
        let mut last_to_end: Option<ValueId<K>> = None;
        for &value in values.iter() {
            let interval = intervals[value.get() as usize];
            if let Some(earlier) = last_to_end
                && interval.first_stage <= intervals[earlier.get() as usize].last_stage
            {
                return Err(VerifyError::BufferOverlap {
                    signal: K::SIGNAL,
                    buffer: u32::try_from(buffer).unwrap_or(u32::MAX),
                    first: earlier.get(),
                    second: value.get(),
                });
            }
            let ends_last = last_to_end.is_none_or(|earlier| {
                interval.last_stage > intervals[earlier.get() as usize].last_stage
            });
            if ends_last {
                last_to_end = Some(value);
            }
        }
    }
    Ok(())
}
