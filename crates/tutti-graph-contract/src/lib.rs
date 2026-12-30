//! Checks that a node of a tutti audio graph keeps the graph's rules.
#![forbid(unsafe_code)]

mod check;
mod release;
mod script;
mod sink;

pub use check::{
    CellWrite, IdleSummary, Rendered, SkipWrite, declaration_of, event_arrives_at_latency,
    event_while_skipped_is_heard, events_are_centred_on_latency,
    events_stay_within_the_declared_rate, every_cell_wakes, f32_agrees_with_f64,
    f32_agrees_with_f64_over, first_call_equals_silence_before, fundamental_group_delay_is_latency,
    idle_is_honest, impulse_arrives_at_latency, impulse_is_centred_on_latency,
    impulse_on_output_is_centred_on_latency, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, render, render_honouring_idle,
    silent_control_equals_cell, write_while_skipped_gives, write_while_skipped_is_heard,
    writes_every_output_sample,
};
pub use release::{RELEASE_BLOCK, Released, releases_what_it_sounds, stops_what_it_started};
pub use script::{
    Instance, MAX_CONTROLS, MAX_SIGNALS, Shape, Source, Step, sound_between_silences,
    standard_script,
};
pub use sink::{
    Combine, Sink, SinkReading, f32_readings_agree_with_f64, idle_reports_keep_the_readings,
    non_finite_input_leaves_readings_finite, readings_do_not_depend_on_the_cut,
};
