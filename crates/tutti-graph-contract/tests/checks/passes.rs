//! A node that breaks no rule passes every check, at both widths.

use crate::pass;
use crate::probe::{Fault, SHAPE, instance, instance_with_cell, scaled};
use tutti_graph_contract::{
    Calls, Change, Gap, InputBlock, Instance, LatencyBy, Shape, Source,
    change_while_skipped_is_heard, every_change_wakes, f32_agrees_with_f64,
    first_call_equals_silence_before, idle_is_honest, latency_is_as_declared,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, render,
    silent_control_equals_knob, writes_every_output_sample,
};
use tutti_graph_node::{PrepareContext, RenderConfig};
use tutti_units::Frame;
use tutti_units::Samples;

fn loud_silent_loud(block: usize) -> Vec<InputBlock> {
    let step = |signal| InputBlock::new(block, signal, Source::Silence);
    let mut script = vec![step(Source::Noise(0.5)); 3];
    script.extend(vec![step(Source::Silence); 4]);
    script.extend(vec![step(Source::Noise(0.5)); 3]);
    script
}

fn every_check<F: tutti_buffers::Float>() {
    let config = RenderConfig::default();
    pass(writes_every_output_sample(
        || instance::<F>(Fault::None),
        SHAPE,
        config,
    ));
    pass(non_finite_input_does_not_latch(
        || instance::<F>(Fault::None),
        SHAPE,
        config,
    ));
    pass(latency_is_as_declared(
        || instance::<F>(Fault::None),
        SHAPE,
        config,
        LatencyBy::Onset,
    ));
    pass(silent_control_equals_knob(
        || instance::<F>(Fault::None),
        SHAPE,
        config,
    ));
    pass(silent_control_equals_knob(
        || instance::<F>(Fault::AddsTheControl),
        SHAPE,
        config,
    ));
    pass(output_does_not_depend_on_the_cut(
        || instance::<F>(Fault::None),
        SHAPE,
        config,
    ));
    pass(first_call_equals_silence_before(
        || instance::<F>(Fault::None),
        SHAPE,
        config,
        Frame::new(1_003),
    ));
}

#[test]
fn an_honest_pass_through_differs_across_the_widths_by_the_rounding_of_its_input() {
    pass(f32_agrees_with_f64(
        || instance::<f32>(Fault::None),
        || instance::<f64>(Fault::None),
        SHAPE,
        RenderConfig::default(),
        None,
        1e-7,
    ));
}

/// Noise a quarter of a step over a step of 2^-7 is the same at both widths, over the whole script
/// and over a horizon.
#[test]
fn noise_between_the_steps_is_exact_at_both_widths() {
    let between = Source::BetweenSteps {
        amplitude: 0.5,
        step: 1.0 / 128.0,
    };
    pass(f32_agrees_with_f64(
        || instance::<f32>(Fault::None).with_sound(0, between),
        || instance::<f64>(Fault::None).with_sound(0, between),
        SHAPE,
        RenderConfig::default(),
        None,
        0.0,
    ));
    pass(f32_agrees_with_f64(
        || instance::<f32>(Fault::None).with_sound(0, between),
        || instance::<f64>(Fault::None).with_sound(0, between),
        SHAPE,
        RenderConfig::default(),
        Some(Samples::new(16)),
        0.0,
    ));
}

#[test]
fn an_output_marked_silent_and_not_written_reads_as_zeros_and_counts_as_written() {
    let step = |signal| InputBlock::new(64, signal, Source::Silence);
    let script = [
        step(Source::Noise(0.5)),
        step(Source::Silence),
        step(Source::Silence),
    ];
    let rendered = pass(render(
        instance::<f32>(Fault::MarksSilenceWithoutWriting),
        SHAPE,
        RenderConfig::default(),
        &script,
        Calls::AsAGraph,
    ));
    assert_eq!(rendered.silenced, 2);
    assert!(
        rendered.blocks[1..]
            .iter()
            .flatten()
            .all(|x| x.to_bits() == 0)
    );
    pass(writes_every_output_sample(
        || instance::<f32>(Fault::MarksSilenceWithoutWriting),
        SHAPE,
        RenderConfig::default(),
    ));
}

#[test]
fn an_honest_pass_through_passes_every_check_at_f32() {
    every_check::<f32>();
}

#[test]
fn an_honest_pass_through_passes_every_check_at_f64() {
    every_check::<f64>();
}

#[test]
fn a_node_that_reports_idle_on_silence_and_keeps_no_state_is_honest_and_is_skipped() {
    let summary = pass(idle_is_honest(
        || instance::<f32>(Fault::ReportsIdle),
        SHAPE,
        RenderConfig::default(),
        &loud_silent_loud(64),
    ));
    assert_eq!(summary.blocks, 10);
    assert_eq!(
        summary.skipped, 3,
        "the first silent block reports; the next three are skipped"
    );
}

#[test]
fn a_node_that_never_reports_idle_is_never_skipped() {
    let summary = pass(idle_is_honest(
        || instance::<f64>(Fault::None),
        SHAPE,
        RenderConfig::default(),
        &loud_silent_loud(64),
    ));
    assert_eq!(summary.skipped, 0);
}

#[test]
fn a_symmetric_response_is_centred_on_its_declared_latency() {
    let config = RenderConfig::default();
    pass(latency_is_as_declared(
        || instance::<f32>(Fault::SymmetricDeclared),
        SHAPE,
        config,
        LatencyBy::Centre,
    ));
    pass(latency_is_as_declared(
        || instance::<f64>(Fault::SymmetricDeclared),
        SHAPE,
        config,
        LatencyBy::Centre,
    ));
}

#[test]
fn a_response_half_a_frame_late_declared_as_one_frame_is_centred_to_within_half_a_frame() {
    pass(latency_is_as_declared(
        || instance::<f64>(Fault::MeanOfTwoDeclaredAsOne),
        SHAPE,
        RenderConfig::default(),
        LatencyBy::Centre,
    ));
}

#[test]
fn a_node_that_reports_idle_once_its_ring_is_under_the_floor_is_honest_and_is_skipped() {
    // `y = 0.9 y + x` is under 1e-9 after 200 frames: 4 blocks of 64 rung out, then the node
    // reports and the remaining silent blocks are skipped.
    let step = |signal| InputBlock::new(64, signal, Source::Silence);
    let mut script = vec![step(Source::Noise(0.5)); 3];
    script.extend(vec![step(Source::Silence); 20]);
    script.extend(vec![step(Source::Noise(0.5)); 3]);
    let summary = pass(idle_is_honest(
        || instance::<f64>(Fault::ReportsAfterTheRingOut),
        SHAPE,
        RenderConfig::default(),
        &script,
    ));
    assert!(summary.skipped >= 10, "{} blocks skipped", summary.skipped);
}

/// The output of an `AddsACell` probe over four blocks of 64 frames of silence, a cell written to 1
/// at frame 100 (inside the second block), in blocks as the script has them.
fn written_at_frame_100(blocks: &[usize]) -> Vec<f64> {
    let (instance, cell) = instance_with_cell::<f64>(Fault::AddsACell);
    let instance = instance.with_tweak_at(100, move || {
        cell.store(1.0f64.to_bits(), std::sync::atomic::Ordering::Relaxed);
    });
    let script: Vec<InputBlock> = blocks
        .iter()
        .map(|&frames| InputBlock::new(frames, Source::Silence, Source::Silence))
        .collect();
    pass(render(
        instance,
        SHAPE,
        RenderConfig::default(),
        &script,
        Calls::EveryBlock,
    ))
    .blocks
    .into_iter()
    .flatten()
    .collect()
}

#[test]
fn a_tweak_at_a_frame_lands_at_that_frame_whatever_the_blocks_are() {
    for blocks in [vec![64; 4], vec![50; 5], vec![7; 37], vec![256]] {
        let heard = written_at_frame_100(&blocks);
        let frames: usize = blocks.iter().sum();
        assert_eq!(heard.len(), frames);
        for (n, y) in heard.iter().enumerate() {
            assert_eq!(*y, f64::from(n >= 100), "frame {n} of blocks {blocks:?}");
        }
    }
}

#[test]
fn a_node_whose_cell_is_written_at_a_frame_passes_the_check_of_the_cut() {
    let make = || {
        let (instance, cell) = instance_with_cell::<f64>(Fault::AddsACell);
        instance.with_tweak_at(100, move || {
            cell.store(0.25f64.to_bits(), std::sync::atomic::Ordering::Relaxed);
        })
    };
    pass(output_does_not_depend_on_the_cut(
        make,
        SHAPE,
        RenderConfig::default(),
    ));
}

#[test]
fn a_source_that_differs_per_channel_reads_each_channel_its_own_value() {
    let levels = Source::Levels([0.1, -0.2, 0.3, 0.4]);
    assert_eq!(levels.sample_at(0, 0, 5), 0.1);
    assert_eq!(levels.sample_at(0, 1, 5), -0.2);
    assert_eq!(levels.sample_at(3, 3, 900), 0.4);
    assert_eq!(levels.sample_at(0, 4, 5), 0.0, "past the fourth channel");
    let impulse = Source::ImpulseOn(1, 40);
    assert_eq!(impulse.sample_at(0, 1, 40), 1.0);
    assert_eq!(impulse.sample_at(0, 0, 40), 0.0, "the other channel");
    assert_eq!(impulse.sample_at(0, 1, 41), 0.0, "the other frame");
}

#[test]
fn a_stereo_pass_through_returns_each_channel_its_own_level() {
    use tutti_buffers::ChannelMap;
    use tutti_graph_node::{
        AudioInput, AudioOutput, Declaration, Io, Node, PrepareError, Processor,
    };
    struct Stereo;
    struct StereoProcessor {
        signal: AudioInput,
        out: AudioOutput,
    }
    impl Node<f64> for Stereo {
        fn prepare(
            &mut self,
            _: &mut PrepareContext<'_>,
        ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
            let mut ports = Declaration::new();
            let signal = ports.audio_input(ChannelMap::STEREO);
            let out = ports.audio_output(ChannelMap::STEREO);
            Ok((ports, Box::new(StereoProcessor { signal, out })))
        }
    }
    impl Processor<f64> for StereoProcessor {
        fn process(&mut self, io: &mut Io<'_, '_, f64>) {
            let (inputs, mut outputs) = io.audio();
            let x = inputs.get(self.signal);
            let mut y = outputs.get_mut(self.out);
            for channel in 0..2 {
                y.plane_mut(channel).copy_from_slice(x.plane(channel));
            }
        }
    }
    let shape = Shape {
        signals: 1,
        controls: 0,
    };
    let script = [InputBlock::new(
        4,
        Source::Levels([0.25, -0.5, 0.0, 0.0]),
        Source::Silence,
    )];
    let heard = pass(render(
        Instance::new(Stereo),
        shape,
        RenderConfig::default(),
        &script,
        Calls::EveryBlock,
    ))
    .blocks;
    assert_eq!(heard[0], [0.25, 0.25, 0.25, 0.25, -0.5, -0.5, -0.5, -0.5]);
}

#[test]
fn a_node_that_wakes_for_its_cell_passes_the_waking_checks() {
    let config = RenderConfig::default();
    let script = Gap::new(300);
    pass(change_while_skipped_is_heard(
        || scaled(Fault::ScalesByACellAndWakes),
        SHAPE,
        config,
        script,
        0.0,
    ));
    pass(every_change_wakes(
        || {
            let (instance, write) = scaled(Fault::ScalesByACellAndWakes);
            (instance, vec![Change::new("gain", write)])
        },
        SHAPE,
        0,
        config,
        script,
        0.0,
    ));
}
