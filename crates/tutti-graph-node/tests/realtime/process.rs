//! R42: `Io` and the rig's call allocate nothing, on every entry point of `Io`.

use assert_no_alloc::assert_no_alloc;
use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_events::Timed;
use tutti_graph_node::testing::Rig;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, EventCapacity, EventInput, EventOutput, Heard, Io,
    Processor, RenderConfig, RenderMode,
};
use tutti_ump::Ump;
use tutti_units::{Frame, Latency, SampleRate, Samples};

/// Visits every entry point of `Io` once per call.
struct Everything {
    input: AudioInput,
    output: AudioOutput,
    events_in: EventInput,
    events_out: EventOutput,
}

impl<F: Float> Processor<F> for Everything {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let frames = io.frames();
        let heard = io.frame();
        {
            let mut block = io.block(self.input, self.output);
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
            let mut iter = io.events_in(self.events_in).iter().map(|e| Timed {
                offset: e.offset,
                value: *e.value,
            });
            [iter.next(), iter.next()]
        };
        let mut out = io.events_out(self.events_out);
        for event in events.into_iter().flatten() {
            let _ = out.push(event);
        }
        let _ = out.push(Timed {
            offset: Samples::new(frames.get().saturating_sub(1)),
            value: Ump::default(),
        });
        let _ = heard.get();
    }
}

fn rig<F: Float>(mode: RenderMode) -> (Rig<F>, EventInput) {
    let config = RenderConfig {
        rate: SampleRate::HZ_48000,
        max_block: MaxBlock::of(Samples::new(64)),
        mode,
    };
    let declaration = Declaration::new(Latency::ZERO)
        .audio_input(ChannelMap::STEREO)
        .audio_output(ChannelMap::STEREO)
        .event_input()
        .event_output(EventCapacity::new(8).unwrap())
        .build()
        .unwrap();
    let [input] = declaration.audio_inputs().indices().unwrap();
    let [output] = declaration.audio_outputs().indices().unwrap();
    let [events_in] = declaration.event_inputs().indices().unwrap();
    let [events_out] = declaration.event_outputs().indices().unwrap();
    let node = Everything {
        input,
        output,
        events_in,
        events_out,
    };
    (Rig::new(declaration, Box::new(node), config), events_in)
}

fn run_without_allocating<F: Float>(mode: RenderMode) {
    let (mut rig, events_in) = rig::<F>(mode);
    let frames = Samples::new(16);
    rig.events_in_mut(events_in)
        .events_mut(frames)
        .push(Timed {
            offset: Samples::new(2),
            value: Ump::default(),
        })
        .unwrap();
    let heard = Heard::new(Frame::new(4_096), Samples::new(120), Samples::new(20));
    for _ in 0..4 {
        assert_no_alloc(|| rig.run(frames, heard).unwrap());
    }
    assert_eq!(rig.faults(), 0);
    // A short block and a full one allocate nothing either; the event at offset 2 is past a block of one.
    rig.events_in_mut(events_in).clear();
    assert_no_alloc(|| rig.run(Samples::new(1), heard).unwrap());
    assert_no_alloc(|| rig.run(Samples::new(64), heard).unwrap());
    assert_eq!(rig.faults(), 0);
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
fn the_heard_frame_is_computed_without_allocating() {
    let heard = Heard::new(Frame::new(9), Samples::new(5), Samples::new(40));
    assert_no_alloc(|| assert_eq!(heard.frame(), Frame::ZERO));
}

#[test]
fn a_panicking_node_is_fused_and_the_calls_after_it_allocate_nothing() {
    struct Panics;
    impl<F: Float> Processor<F> for Panics {
        fn process(&mut self, _: &mut Io<'_, '_, F>) {
            panic!("the first call blows the fuse");
        }
    }
    let config = RenderConfig {
        rate: SampleRate::HZ_48000,
        max_block: MaxBlock::of(Samples::new(8)),
        mode: RenderMode::Realtime,
    };
    let declaration = Declaration::new(Latency::ZERO)
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let mut rig = Rig::<f32>::new(declaration, Box::new(Panics), config);
    let heard = Heard::new(Frame::ZERO, Samples::ZERO, Samples::ZERO);
    // The panic itself allocates its payload: that call is outside the gate.
    rig.run(Samples::new(8), heard).unwrap();
    assert_eq!(rig.faults(), 1);
    assert_no_alloc(|| rig.run(Samples::new(8), heard).unwrap());
    assert_eq!(rig.faults(), 1);
}
