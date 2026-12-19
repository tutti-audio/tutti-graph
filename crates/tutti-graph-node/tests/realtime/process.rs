//! R42: `Io` and the rig's call allocate nothing, on every entry point of `Io`.

use assert_no_alloc::assert_no_alloc;
use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, AudioInput, AudioOutput, Declaration, EventInput, EventOutput, FixedRate,
    Io, OutputFrame, Processor, RenderConfig, RenderMode,
};
use tutti_ump::Ump;
use tutti_units::{Frame, Latency, SampleRate, Samples};

/// Visits every entry point of `Io` once per call.
struct Everything {
    input: AudioInput,
    output: AudioOutput,
    event_inputs: EventInput,
    event_outputs: EventOutput,
}

impl<F: Float> Processor<F> for Everything {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let frames = io.block_frames();
        let output = io.output_frame();
        {
            let mut block = io.audio_block(self.input, self.output);
            let (input, mut output) = block.split();
            for (src, dst) in input.iter().zip(output.iter_mut()) {
                dst.copy_from_slice(src);
            }
        }
        {
            let (inputs, mut outputs) = io.audio();
            let gain = F::from_design(0.5);
            for (_, input) in inputs.iter() {
                let _ = input.channels();
            }
            let _ = inputs.get(self.input);
            let _ = inputs.len() + outputs.len();
            for (_, mut output) in outputs.iter_mut() {
                output
                    .iter_mut()
                    .flat_map(|p| p.iter_mut())
                    .for_each(|x| *x *= gain);
            }
            let _ = outputs.get_mut(self.output);
        }
        let events: [Option<Timed<Ump>>; 2] = {
            let mut iter = io.event_input(self.event_inputs).iter().map(|e| Timed {
                offset: e.offset,
                value: *e.value,
            });
            [iter.next(), iter.next()]
        };
        let mut out = io.event_output(self.event_outputs);
        for event in events.into_iter().flatten() {
            let _ = out.push(event);
        }
        let _ = out.push(Timed {
            offset: Samples::new(frames.get().saturating_sub(1)),
            value: Ump::default(),
        });
        let _ = output.get();
    }
}

fn rig<F: Float>(mode: RenderMode) -> (NodeRig<F>, EventInput) {
    let config = RenderConfig::new(
        SampleRate::HZ_48000,
        MaxBlock::new(Samples::new(64)).unwrap(),
    )
    .mode(mode);
    let declaration = Declaration::new(Latency::ZERO)
        .audio_input(ChannelMap::STEREO)
        .audio_output(ChannelMap::STEREO)
        .event_input()
        .event_output(FixedRate::new(8).unwrap())
        .build()
        .unwrap();
    let [input] = declaration.audio_inputs().indices().unwrap();
    let [output] = declaration.audio_outputs().indices().unwrap();
    let [event_inputs] = declaration.event_inputs().indices().unwrap();
    let [event_outputs] = declaration.event_outputs().indices().unwrap();
    let node = Everything {
        input,
        output,
        event_inputs,
        event_outputs,
    };
    (
        NodeRig::new(declaration, Box::new(node), config),
        event_inputs,
    )
}

fn run_without_allocating<F: Float>(mode: RenderMode) {
    let (mut rig, event_inputs) = rig::<F>(mode);
    let frames = Samples::new(16);
    rig.event_input_mut(event_inputs)
        .events_mut(frames)
        .push(Timed {
            offset: Samples::new(2),
            value: Ump::default(),
        })
        .unwrap();
    let output = OutputFrame::new(
        Frame::new(4_096),
        Alignment::new(Samples::new(120)),
        Arrival::new(Samples::new(20)),
    );
    for _ in 0..4 {
        assert_no_alloc(|| rig.run(frames, output).unwrap());
    }
    assert!(rig.panic_message().is_none());
    // A short block and a full one allocate nothing either; the event at offset 2 is past a block of one.
    rig.event_input_mut(event_inputs).clear();
    assert_no_alloc(|| rig.run(Samples::new(1), output).unwrap());
    assert_no_alloc(|| rig.run(Samples::new(64), output).unwrap());
    assert!(rig.panic_message().is_none());
}

#[test]
fn every_entry_point_of_io_runs_without_allocating_at_f32() {
    run_without_allocating::<f32>(RenderMode::Realtime);
}

#[test]
fn every_entry_point_of_io_runs_without_allocating_at_f64() {
    run_without_allocating::<f64>(RenderMode::Realtime);
}

#[test]
fn the_output_frame_is_computed_without_allocating() {
    let output = OutputFrame::new(
        Frame::new(9),
        Alignment::new(Samples::new(5)),
        Arrival::new(Samples::new(40)),
    );
    assert_no_alloc(|| assert_eq!(output.frame(), Frame::ZERO));
}

#[test]
fn a_panicking_node_is_fused_and_the_calls_after_it_allocate_nothing() {
    struct Panics;
    impl<F: Float> Processor<F> for Panics {
        fn process(&mut self, _: &mut Io<'_, '_, F>) {
            panic!("the first call blows the fuse");
        }
    }
    let config = RenderConfig::new(
        SampleRate::HZ_48000,
        MaxBlock::new(Samples::new(8)).unwrap(),
    )
    .mode(RenderMode::Realtime);
    let declaration = Declaration::new(Latency::ZERO)
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let mut rig = NodeRig::<f32>::new(declaration, Box::new(Panics), config);
    let output = OutputFrame::new(
        Frame::ZERO,
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    );
    // The panic itself allocates its payload: that call is outside the gate.
    rig.run(Samples::new(8), output).unwrap();
    assert!(rig.panic_message().is_some());
    assert_no_alloc(|| rig.run(Samples::new(8), output).unwrap());
    assert!(rig.panic_message().is_some());
}
