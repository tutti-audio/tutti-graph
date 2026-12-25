//! D70 (the node's side): a node reads whether an input is silent, marks an output silent and
//! reports idle through `Io`, and the renderer reads the marks and the report from the views.

use crate::config;
use tutti_buffers::{ChannelMap, Float, PlanesBuf};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, AudioInPlace, AudioInput, AudioOutput, Declaration, FixedRate, Io,
    OutputFrame, PortViews, Processor, Rate, RateLimiter, RenderMode,
};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

fn output_frame_zero() -> OutputFrame {
    OutputFrame::new(
        Frame::ZERO,
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    )
}

#[test]
fn io_reads_the_silence_of_each_input_as_the_renderer_gave_it() {
    let silent = PlanesBuf::<f32>::zero(ChannelMap::MONO.channels(), Samples::new(8));
    let sound = PlanesBuf::<f32>::zero(ChannelMap::MONO.channels(), Samples::new(8));
    let mut in_place = PlanesBuf::<f32>::zero(ChannelMap::MONO.channels(), Samples::new(8));
    let mut views = PortViews::new();
    views.push_audio_input(silent.as_planes(), true).unwrap();
    views.push_audio_input(sound.as_planes(), false).unwrap();
    views
        .push_audio_in_place(in_place.as_planes_mut(), true)
        .unwrap();
    let mut declaration = Declaration::new();
    declaration.audio_input(ChannelMap::MONO);
    declaration.audio_input(ChannelMap::MONO);
    declaration.audio_in_place(ChannelMap::MONO);
    let [first, second]: [AudioInput; 2] = declaration.audio_inputs().indices().unwrap();
    let [port]: [AudioInPlace; 1] = declaration.audio_in_places().indices().unwrap();
    let mut io = Io::new(&mut views, Samples::new(8), output_frame_zero()).unwrap();
    assert!(io.audio_input_is_silent(first));
    assert!(!io.audio_input_is_silent(second));
    assert!(io.audio_in_place_is_silent(port));
    // The inputs view of `audio` carries the flags the views were given, input by input.
    let (inputs, _) = io.audio();
    assert!(inputs.is_silent(first));
    assert!(!inputs.is_silent(second));
}

/// Writes the flag of each of its two inputs, read through the inputs view of `audio`, to the two
/// channels of its output.
struct ViewFlags {
    inputs: [AudioInput; 2],
    output: AudioOutput,
}

impl<F: Float> Processor<F> for ViewFlags {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let through_io = self.inputs.map(|input| io.audio_input_is_silent(input));
        let (inputs, mut outputs) = io.audio();
        let through_view = self.inputs.map(|input| inputs.is_silent(input));
        // A flag that differs between the two readings is written as 2, so the test sees it.
        let mut out = outputs.get_mut(self.output);
        for ((plane, via_io), via_view) in out.iter_mut().zip(through_io).zip(through_view) {
            plane.fill(F::lit(if via_io == via_view {
                if via_view { 1.0 } else { 0.0 }
            } else {
                2.0
            }));
        }
    }
}

#[test]
fn the_inputs_view_of_audio_reads_the_flag_the_rig_marked_and_the_one_io_reads() {
    let mut declaration = Declaration::new();
    let first = declaration.audio_input(ChannelMap::MONO);
    let second = declaration.audio_input(ChannelMap::MONO);
    let output = declaration.audio_output(ChannelMap::STEREO);
    let mut rig = NodeRig::<f32>::new(
        declaration,
        Box::new(ViewFlags {
            inputs: [first, second],
            output,
        }),
        config(RenderMode::Realtime),
    )
    .unwrap();
    let frames = Samples::new(4);
    let flags = |rig: &NodeRig<f32>| {
        let out = rig.audio_output(output);
        [out.plane(0)[0], out.plane(1)[0]]
    };
    rig.run(frames, output_frame_zero()).unwrap();
    assert_eq!(flags(&rig), [0.0, 0.0], "no input is marked");
    rig.silence_audio_input(second);
    rig.run(frames, output_frame_zero()).unwrap();
    assert_eq!(flags(&rig), [0.0, 1.0], "the mark names the second input");
    rig.silence_audio_input(first);
    rig.run(frames, output_frame_zero()).unwrap();
    assert_eq!(flags(&rig), [1.0, 0.0], "the mark ended with the call");
}

#[test]
fn the_inputs_view_refuses_a_port_the_node_lacks() {
    let silent = PlanesBuf::<f32>::zero(ChannelMap::MONO.channels(), Samples::new(8));
    let mut views = PortViews::new();
    views.push_audio_input(silent.as_planes(), true).unwrap();
    let mut declaration = Declaration::new();
    declaration.audio_input(ChannelMap::MONO);
    let other = declaration.audio_input(ChannelMap::MONO);
    let mut io = Io::new(&mut views, Samples::new(8), output_frame_zero()).unwrap();
    let (inputs, _) = io.audio();
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| inputs.is_silent(other)))
        .unwrap_err();
    let text = panic.downcast_ref::<String>().unwrap();
    assert!(text.contains("out of range"), "{text}");
}

/// Marks its first output silent, writes its second, and reports idle when asked.
struct Quiet {
    marked: AudioOutput,
    written: AudioOutput,
    idle: bool,
}

impl<F: Float> Processor<F> for Quiet {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        io.silence_audio_output(self.marked);
        let (_, mut outputs) = io.audio();
        outputs
            .get_mut(self.written)
            .iter_mut()
            .for_each(|plane| plane.fill(F::lit(0.0)));
        if self.idle {
            io.report_idle();
        }
    }
}

#[test]
fn the_views_report_the_outputs_a_call_marked_and_whether_it_rested() {
    let mut declaration = Declaration::new();
    let marked = declaration.audio_output(ChannelMap::MONO);
    let written = declaration.audio_output(ChannelMap::MONO);
    for idle in [false, true] {
        let mut rig = tutti_graph_node::testing::NodeRig::<f32>::new(
            declaration.clone(),
            Box::new(Quiet {
                marked,
                written,
                idle,
            }),
            config(RenderMode::Realtime),
        )
        .unwrap();
        rig.run(Samples::new(8), output_frame_zero()).unwrap();
        assert!(rig.audio_output_is_silent(marked));
        assert!(!rig.audio_output_is_silent(written));
        assert_eq!(rig.has_reported_idle(), idle);
    }
}

#[test]
fn a_port_index_out_of_range_for_silence_panics_by_name() {
    let mut slots = vec![
        tutti_events::Timed {
            offset: Samples::ZERO,
            value: Ump::default(),
        };
        1
    ];
    let mut state = tutti_graph_node::EventPortState::new(
        RateLimiter::new(Rate::new(1), config(RenderMode::Realtime).max_block()).unwrap(),
    );
    let mut views = PortViews::<f32>::new();
    views.push_event_output(&mut slots, &mut state).unwrap();
    let mut declaration = Declaration::new();
    let port = declaration.audio_input(ChannelMap::MONO);
    let io = Io::new(&mut views, Samples::new(8), output_frame_zero()).unwrap();
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        io.audio_input_is_silent(port)
    }))
    .unwrap_err();
    let text = panic.downcast_ref::<String>().unwrap();
    assert!(text.contains("out of range"), "{text}");
}

/// Writes, to its output, the flag of each input and the first sample each input and in-place
/// port holds: one output channel per reading, in the order flag(input), sample(input),
/// flag(in place), sample(in place). Reports idle when asked and counts its calls.
struct Probe {
    input: AudioInput,
    in_place: AudioInPlace,
    output: AudioOutput,
    idle: bool,
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl<F: Float> Processor<F> for Probe {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        self.calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let flag = |silent: bool| F::lit(if silent { 1.0 } else { 0.0 });
        let readings = [
            flag(io.audio_input_is_silent(self.input)),
            io.audio_input(self.input).plane(0)[0],
            flag(io.audio_in_place_is_silent(self.in_place)),
            io.audio_in_place(self.in_place).plane(0)[0],
        ];
        let (_, mut outputs) = io.audio();
        let mut out = outputs.get_mut(self.output);
        for (plane, reading) in out.iter_mut().zip(readings) {
            plane.fill(reading);
        }
        if self.idle {
            io.report_idle();
        }
    }
}

/// A rig over a `Probe` with one input, one in-place port and four output channels, and the call counter.
fn probe_rig(
    idle: bool,
) -> (
    NodeRig<f32>,
    AudioInput,
    AudioInPlace,
    AudioOutput,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    let mut declaration = Declaration::new();
    let input = declaration.audio_input(ChannelMap::MONO);
    let in_place = declaration.audio_in_place(ChannelMap::MONO);
    let output = declaration.audio_output(ChannelMap::Discrete(tutti_buffers::ChannelCount::QUAD));
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rig = NodeRig::new(
        declaration,
        Box::new(Probe {
            input,
            in_place,
            output,
            idle,
            calls: calls.clone(),
        }),
        config(RenderMode::Realtime),
    )
    .unwrap();
    (rig, input, in_place, output, calls)
}

fn calls(counter: &std::sync::atomic::AtomicUsize) -> usize {
    counter.load(std::sync::atomic::Ordering::Relaxed)
}

fn fill(rig: &mut NodeRig<f32>, input: AudioInput, in_place: AudioInPlace) {
    rig.audio_input_mut(input).plane_mut(0).fill(5.0);
    rig.audio_in_place(in_place).plane_mut(0).fill(7.0);
}

#[test]
fn the_rig_marks_an_input_and_an_in_place_port_silent_for_one_run_and_zeroes_them() {
    let (mut rig, input, in_place, output, _) = probe_rig(false);
    let frames = Samples::new(4);
    fill(&mut rig, input, in_place);
    rig.run(frames, output_frame_zero()).unwrap();
    let out = rig.audio_output(output);
    assert_eq!(
        [
            out.plane(0)[0],
            out.plane(1)[0],
            out.plane(2)[0],
            out.plane(3)[0]
        ],
        [0.0, 5.0, 0.0, 7.0]
    );
    fill(&mut rig, input, in_place);
    rig.silence_audio_input(input);
    rig.silence_audio_in_place(in_place);
    rig.run(frames, output_frame_zero()).unwrap();
    let out = rig.audio_output(output);
    assert_eq!(
        [
            out.plane(0)[0],
            out.plane(1)[0],
            out.plane(2)[0],
            out.plane(3)[0]
        ],
        [1.0, 0.0, 1.0, 0.0]
    );
    // The mark ended with the call.
    fill(&mut rig, input, in_place);
    rig.run(frames, output_frame_zero()).unwrap();
    let out = rig.audio_output(output);
    assert_eq!([out.plane(0)[0], out.plane(2)[0]], [0.0, 0.0]);
}

#[test]
fn the_rig_marks_one_port_without_marking_the_other() {
    let (mut rig, input, in_place, output, _) = probe_rig(false);
    fill(&mut rig, input, in_place);
    rig.silence_audio_input(input);
    rig.run(Samples::new(4), output_frame_zero()).unwrap();
    let out = rig.audio_output(output);
    assert_eq!(
        [
            out.plane(0)[0],
            out.plane(1)[0],
            out.plane(2)[0],
            out.plane(3)[0]
        ],
        [1.0, 0.0, 0.0, 7.0]
    );
}

#[test]
fn an_idle_node_with_every_input_marked_silent_is_skipped_only_when_the_rig_honours_idle() {
    let frames = Samples::new(4);
    for honour in [false, true] {
        let (mut rig, input, in_place, output, counter) = probe_rig(true);
        rig.honour_idle(honour);
        let run = |rig: &mut NodeRig<f32>| {
            rig.silence_audio_input(input);
            rig.silence_audio_in_place(in_place);
            rig.run(frames, output_frame_zero()).unwrap();
        };
        // The first call is made: the node has not reported idle yet.
        run(&mut rig);
        assert!(!rig.is_skipped());
        assert!(rig.has_reported_idle());
        run(&mut rig);
        assert_eq!(rig.is_skipped(), honour);
        assert_eq!(calls(&counter), if honour { 1 } else { 2 });
        // A skipped call leaves silence; a call the node answers writes its flags.
        let out = rig.audio_output(output);
        let zeros = out.iter().all(|plane| plane.iter().all(|x| *x == 0.0));
        assert_eq!(zeros, honour);
        assert_eq!(rig.audio_output_is_silent(output), honour);
        assert!(rig.has_finite_outputs());
        assert!(rig.has_reported_idle());
    }
}

#[test]
fn a_skipped_node_is_called_again_when_an_input_or_an_in_place_port_has_sound() {
    let frames = Samples::new(4);
    let (mut rig, input, in_place, _, counter) = probe_rig(true);
    rig.honour_idle(true);
    for _ in 0..2 {
        rig.silence_audio_input(input);
        rig.silence_audio_in_place(in_place);
        rig.run(frames, output_frame_zero()).unwrap();
    }
    assert!(rig.is_skipped());
    assert_eq!(calls(&counter), 1);
    // The input has sound.
    rig.silence_audio_in_place(in_place);
    rig.run(frames, output_frame_zero()).unwrap();
    assert!(!rig.is_skipped());
    assert_eq!(calls(&counter), 2);
    // The in-place port has sound.
    rig.silence_audio_input(input);
    rig.run(frames, output_frame_zero()).unwrap();
    assert!(!rig.is_skipped());
    assert_eq!(calls(&counter), 3);
}

/// Reports idle only when `quiet` is set, and counts its calls.
struct Moody {
    quiet: std::sync::Arc<std::sync::atomic::AtomicBool>,
    calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl<F: Float> Processor<F> for Moody {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        self.calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if self.quiet.load(std::sync::atomic::Ordering::Relaxed) {
            io.report_idle();
        }
    }
}

#[test]
fn a_node_whose_last_call_did_not_report_idle_is_called_with_silent_inputs() {
    let mut declaration = Declaration::new();
    let input = declaration.audio_input(ChannelMap::MONO);
    let quiet = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut rig = NodeRig::<f32>::new(
        declaration,
        Box::new(Moody {
            quiet: quiet.clone(),
            calls: counter.clone(),
        }),
        config(RenderMode::Realtime),
    )
    .unwrap();
    rig.honour_idle(true);
    for _ in 0..2 {
        rig.silence_audio_input(input);
        rig.run(Samples::new(4), output_frame_zero()).unwrap();
        assert!(!rig.is_skipped());
    }
    assert_eq!(calls(&counter), 2);
    quiet.store(true, std::sync::atomic::Ordering::Relaxed);
    rig.silence_audio_input(input);
    rig.run(Samples::new(4), output_frame_zero()).unwrap();
    rig.silence_audio_input(input);
    rig.run(Samples::new(4), output_frame_zero()).unwrap();
    assert!(rig.is_skipped());
    assert_eq!(calls(&counter), 3);
}

#[test]
fn an_event_at_an_input_or_an_in_place_event_port_ends_the_skip() {
    let mut declaration = Declaration::new();
    let inbox = declaration.event_input();
    let port = declaration.event_in_place(FixedRate::new(4).unwrap());
    let quiet = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut rig = NodeRig::<f32>::new(
        declaration,
        Box::new(Moody {
            quiet,
            calls: counter.clone(),
        }),
        config(RenderMode::Realtime),
    )
    .unwrap();
    rig.honour_idle(true);
    let frames = Samples::new(8);
    let event = || tutti_events::Timed {
        offset: Samples::ZERO,
        value: Ump::default(),
    };
    rig.run(frames, output_frame_zero()).unwrap();
    rig.run(frames, output_frame_zero()).unwrap();
    assert!(rig.is_skipped());
    assert_eq!(calls(&counter), 1);
    rig.event_input_mut(inbox)
        .events_mut(frames)
        .push(event())
        .unwrap();
    rig.run(frames, output_frame_zero()).unwrap();
    assert!(!rig.is_skipped());
    assert_eq!(calls(&counter), 2);
    rig.event_input_mut(inbox).clear();
    rig.event_in_place(port)
        .events_mut(frames)
        .push(event())
        .unwrap();
    rig.run(frames, output_frame_zero()).unwrap();
    assert!(!rig.is_skipped());
    assert_eq!(calls(&counter), 3);
}

/// Marks its output silent and writes nothing.
struct MarksOnly(AudioOutput);

impl<F: Float> Processor<F> for MarksOnly {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        io.silence_audio_output(self.0);
    }
}

#[test]
fn an_output_the_node_marked_silent_and_left_unwritten_reads_as_zeros_and_is_finite() {
    let mut declaration = Declaration::new();
    let out = declaration.audio_output(ChannelMap::MONO);
    let mut rig = NodeRig::<f32>::new(
        declaration,
        Box::new(MarksOnly(out)),
        config(RenderMode::Realtime),
    )
    .unwrap();
    rig.run(Samples::new(8), output_frame_zero()).unwrap();
    assert!(rig.audio_output_is_silent(out));
    assert_eq!(rig.audio_output(out).plane(0), &[0.0; 8]);
    assert!(rig.has_finite_outputs());
}

/// Reports idle in every call and answers `wakes` with its flag, or panics where `panics` is set.
struct Waking {
    wakes: std::sync::Arc<std::sync::atomic::AtomicBool>,
    panics: bool,
    out: AudioOutput,
}

impl Processor<f32> for Waking {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.audio_output(self.out).plane_mut(0).fill(1.0);
        io.report_idle();
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        assert!(!self.panics, "wakes");
        self.wakes.load(std::sync::atomic::Ordering::Relaxed)
    }
}

fn waking_rig(
    panics: bool,
) -> (
    NodeRig<f32>,
    AudioOutput,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    let mut declaration = Declaration::new();
    declaration.audio_output(ChannelMap::MONO);
    let [out]: [AudioOutput; 1] = declaration.audio_outputs().indices().unwrap();
    let wakes = std::sync::Arc::default();
    let node = Waking {
        wakes: std::sync::Arc::clone(&wakes),
        panics,
        out,
    };
    let mut rig = NodeRig::new(declaration, Box::new(node), config(RenderMode::Realtime)).unwrap();
    rig.honour_idle(true);
    (rig, out, wakes)
}

#[test]
fn the_rig_calls_an_idle_node_that_wakes_and_skips_one_that_does_not() {
    let (mut rig, out, wakes) = waking_rig(false);
    let run = |rig: &mut NodeRig<f32>| {
        rig.run(Samples::new(4), output_frame_zero()).unwrap();
        (rig.is_skipped(), rig.audio_output(out).plane(0)[0])
    };
    assert_eq!(run(&mut rig), (false, 1.0));
    assert_eq!(run(&mut rig), (true, 0.0));
    wakes.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(run(&mut rig), (false, 1.0));
}

#[test]
fn a_panic_in_wakes_fuses_the_node_in_the_rig() {
    let (mut rig, out, _) = waking_rig(true);
    rig.run(Samples::new(4), output_frame_zero()).unwrap();
    for _ in 0..2 {
        rig.run(Samples::new(4), output_frame_zero()).unwrap();
        assert_eq!(rig.panic_message(), Some("wakes"));
        assert_eq!(rig.audio_output(out).plane(0)[0], 0.0);
    }
}

/// Reports idle in every call and keeps what `wakes` was last given.
struct Asked(std::sync::Arc<std::sync::Mutex<Option<(Frame, Samples)>>>);

impl Processor<f32> for Asked {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.report_idle();
    }

    fn wakes(&mut self, output_frame: Frame, block_frames: Samples) -> bool {
        *self.0.lock().unwrap() = Some((output_frame, block_frames));
        false
    }
}

#[test]
fn the_rig_gives_wakes_the_output_frame_and_length_of_the_block() {
    let asked = std::sync::Arc::default();
    let node = Asked(std::sync::Arc::clone(&asked));
    let mut rig = NodeRig::<f32>::new(
        Declaration::new(),
        Box::new(node),
        config(RenderMode::Realtime),
    )
    .unwrap();
    rig.honour_idle(true);
    let output = OutputFrame::new(
        Frame::new(1_000),
        Alignment::new(Samples::new(256)),
        Arrival::new(Samples::new(192)),
    );
    rig.run(Samples::new(8), output).unwrap();
    rig.run(Samples::new(4), output).unwrap();
    assert!(rig.is_skipped());
    assert_eq!(
        *asked.lock().unwrap(),
        Some((Frame::new(1_064), Samples::new(4)))
    );
}
