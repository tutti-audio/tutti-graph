//! The checks of a node with an event input: an honest gate passes them, and each way a gate can
//! mishandle its events is caught.

use crate::gate::{Fault, SHAPE, gate, note_off, note_on, timed};
use crate::pass;
use std::sync::atomic::Ordering;
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_contract::{
    Calls, Change, Gap, InputBlock, Instance, LatencyBy, Source, change_while_skipped_is_heard,
    event_while_skipped_is_heard, every_change_wakes, f32_agrees_with_f64,
    first_call_equals_silence_before, idle_is_honest, latency_is_as_declared,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, render,
    writes_every_output_sample,
};
use tutti_graph_node::RenderConfig;
use tutti_ump::Ump;
use tutti_units::Frame;

/// A note of 200 frames every 400, from frame 5 to past the frames any check reads: none starts at
/// the start of a block.
fn notes() -> Vec<Timed<Ump>> {
    (0..60)
        .flat_map(|k| {
            [
                timed(k * 400 + 5, note_on()),
                timed(k * 400 + 205, note_off()),
            ]
        })
        .collect()
}

fn played<F: Float>(fault: Fault) -> Instance<F> {
    gate(fault, notes()).0
}

/// A note that ends before the silence of `script` and one that starts with the sound after it.
fn around_the_silence(script: Gap) -> [Timed<Ump>; 3] {
    [
        timed(3, note_on()),
        timed(100, note_off()),
        timed(script.resume_frame(), note_on()),
    ]
}

/// A gate asleep through the silence of `script`, and the write of its level.
fn level_written(fault: Fault, script: Gap) -> (Instance<f64>, impl FnOnce() + 'static) {
    let (instance, level) = gate(fault, around_the_silence(script));
    let write = move || level.store(0.5f64.to_bits(), Ordering::Relaxed);
    (instance, write)
}

/// Silent signal for 14 blocks, with a note in the first five and another from frame 700.
fn silent_signal() -> Vec<InputBlock> {
    vec![InputBlock::new(64, Source::Silence, Source::Silence); 14]
}

fn two_notes() -> [Timed<Ump>; 4] {
    [
        timed(10, note_on()),
        timed(300, note_off()),
        timed(700, note_on()),
        timed(750, note_off()),
    ]
}

fn idle(fault: Fault) -> tutti_graph_contract::IdleSummary {
    pass(idle_is_honest(
        || gate::<f64>(fault, two_notes()).0,
        SHAPE,
        RenderConfig::default(),
        &silent_signal(),
    ))
}

fn woken_by_a_note(fault: Fault) {
    let script = Gap::new(200);
    pass(event_while_skipped_is_heard(
        || gate::<f64>(fault, around_the_silence(script)).0,
        0,
        note_on(),
        SHAPE,
        RenderConfig::default(),
        script,
        0.0,
    ));
}

fn every_check<F: Float>() {
    let config = RenderConfig::default();
    let make = || played::<F>(Fault::None);
    pass(writes_every_output_sample(make, SHAPE, config));
    pass(non_finite_input_does_not_latch(make, SHAPE, config));
    pass(latency_is_as_declared(
        || gate::<F>(Fault::None, []).0,
        SHAPE,
        config,
        LatencyBy::Onset,
    ));
    pass(latency_is_as_declared(
        || gate::<F>(Fault::None, []).0,
        SHAPE,
        config,
        LatencyBy::Centre,
    ));
    pass(output_does_not_depend_on_the_cut(make, SHAPE, config));
    pass(first_call_equals_silence_before(
        make,
        SHAPE,
        config,
        Frame::new(1_003),
    ));
    let script = Gap::new(200);
    pass(event_while_skipped_is_heard(
        || gate::<F>(Fault::None, around_the_silence(script)).0,
        0,
        note_on(),
        SHAPE,
        config,
        script,
        0.0,
    ));
}

#[test]
fn an_honest_gate_passes_every_check_at_f32() {
    every_check::<f32>();
}

#[test]
fn an_honest_gate_passes_every_check_at_f64() {
    every_check::<f64>();
}

#[test]
fn an_honest_gate_agrees_across_the_widths() {
    pass(f32_agrees_with_f64(
        || played::<f32>(Fault::None),
        || played::<f64>(Fault::None),
        SHAPE,
        RenderConfig::default(),
        None,
        1e-6,
    ));
}

#[test]
fn an_honest_gate_sleeps_between_its_notes_and_is_woken_by_the_next() {
    let summary = idle(Fault::None);
    // The calls from frame 320 to the block of the second note, and those after it.
    assert!(summary.skipped >= 6, "{summary:?}");
    let rendered = pass(render(
        gate::<f64>(Fault::None, two_notes()).0,
        SHAPE,
        RenderConfig::default(),
        &silent_signal(),
        Calls::AsAGraph,
    ));
    // Frame 700 is frame 60 of block 10.
    assert_eq!(rendered.blocks[10][59], 0.0);
    assert_eq!(rendered.blocks[10][60], 1.0);
}

#[test]
fn an_honest_gate_passes_the_skipped_writes() {
    let script = Gap::new(200);
    pass(change_while_skipped_is_heard(
        || level_written(Fault::None, script),
        SHAPE,
        RenderConfig::default(),
        script,
        0.0,
    ));
    let script = Gap::new(300);
    pass(every_change_wakes(
        || {
            let (instance, write) = level_written(Fault::None, script);
            (instance, vec![Change::new("level", write)])
        },
        SHAPE,
        1,
        RenderConfig::default(),
        script,
        0.0,
    ));
}

#[test]
#[should_panic(expected = "the write does not wake the node")]
fn a_gate_that_does_not_wake_for_its_level_is_caught() {
    let script = Gap::new(200);
    pass(change_while_skipped_is_heard(
        || level_written(Fault::DoesNotWake, script),
        SHAPE,
        RenderConfig::default(),
        script,
        0.0,
    ));
}

#[test]
#[should_panic(expected = "the node acts before the event's frame")]
fn a_gate_that_opens_before_the_frame_of_its_note_is_caught_at_the_wake() {
    woken_by_a_note(Fault::IgnoresTheFrame);
}

#[test]
#[should_panic(expected = "cut into blocks of 1 frames")]
fn a_gate_that_ignores_the_frame_of_its_note_is_caught_by_the_cut() {
    pass(output_does_not_depend_on_the_cut(
        || played::<f64>(Fault::IgnoresTheFrame),
        SHAPE,
        RenderConfig::default(),
    ));
}

#[test]
#[should_panic(expected = "block 0 from the event")]
fn a_gate_that_drops_the_note_that_woke_it_is_caught() {
    woken_by_a_note(Fault::DropsTheEventItWokeFor);
}

#[test]
#[should_panic(expected = "the event changes the sound that follows it by")]
fn a_note_that_is_not_heard_is_refused() {
    woken_by_a_note(Fault::IgnoresEvents);
}

#[test]
#[should_panic(expected = "honouring the idle reports")]
fn a_gate_that_stays_idle_after_a_note_on_is_caught() {
    let _ = idle(Fault::StaysIdleAfterANoteOn);
}

#[test]
#[should_panic(expected = "left unwritten")]
fn a_gate_that_stops_writing_at_an_event_is_caught() {
    pass(writes_every_output_sample(
        || played::<f32>(Fault::LeavesTheFramesFromAnEventUnwritten),
        SHAPE,
        RenderConfig::default(),
    ));
}

#[test]
#[should_panic(expected = "first called at frame 1003")]
fn a_gate_that_counts_the_frames_it_was_called_for_is_caught() {
    pass(first_call_equals_silence_before(
        || played::<f64>(Fault::CountsItsOwnFrames),
        SHAPE,
        RenderConfig::default(),
        Frame::new(1_003),
    ));
}

/// A gate whose only note is past the frames the checks below read.
fn late() -> Instance<f64> {
    gate(Fault::None, [timed(1 << 30, note_on())]).0
}

#[test]
#[should_panic(expected = "event input 0 is given no event")]
fn a_case_whose_events_miss_the_cut_check_is_refused() {
    pass(output_does_not_depend_on_the_cut(
        late,
        SHAPE,
        RenderConfig::default(),
    ));
}

#[test]
#[should_panic(expected = "event input 0 is given no event")]
fn a_case_whose_events_miss_the_written_samples_check_is_refused() {
    pass(writes_every_output_sample(
        late,
        SHAPE,
        RenderConfig::default(),
    ));
}

#[test]
#[should_panic(expected = "event input 0 is given no event")]
fn a_case_whose_events_miss_the_first_call_check_is_refused() {
    pass(first_call_equals_silence_before(
        late,
        SHAPE,
        RenderConfig::default(),
        Frame::new(1_003),
    ));
}

#[test]
#[should_panic(expected = "event input 0 is given no event")]
fn a_case_whose_events_miss_the_idle_script_is_refused() {
    let _ = pass(idle_is_honest(
        late,
        SHAPE,
        RenderConfig::default(),
        &silent_signal(),
    ));
}

#[test]
#[should_panic(expected = "events to event input 1, and the node declares 1")]
fn events_for_a_port_the_node_has_not_are_refused() {
    pass(writes_every_output_sample(
        || played::<f64>(Fault::None).with_events(1, [timed(0, note_on())]),
        SHAPE,
        RenderConfig::default(),
    ));
}
