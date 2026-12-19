//! D70 (the node's side): a node reads whether an input is silent, marks an output silent and
//! reports rest through `Io`, and the renderer reads the marks and the report from the views.

use crate::config;
use tutti_buffers::{ChannelMap, Float, PlanesBuf};
use tutti_graph_node::{
    Alignment, Arrival, AudioInput, AudioMut, AudioOutput, Declaration, EventRate, Io, OutputFrame,
    PortViews, Processor, Rate, RenderMode,
};
use tutti_ump::Ump;
use tutti_units::{Frame, Latency, Samples};

fn at_zero() -> OutputFrame {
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
        .push_audio_mut(in_place.as_planes_mut(), true)
        .unwrap();
    let declaration = Declaration::new(Latency::ZERO)
        .audio_input(ChannelMap::MONO)
        .audio_input(ChannelMap::MONO)
        .audio_mut(ChannelMap::MONO)
        .build()
        .unwrap();
    let [first, second]: [AudioInput; 2] = declaration.audio_inputs().indices().unwrap();
    let [port]: [AudioMut; 1] = declaration.audio_muts().indices().unwrap();
    let io = Io::new(&mut views, Samples::new(8), at_zero()).unwrap();
    assert!(io.audio_input_is_silent(first));
    assert!(!io.audio_input_is_silent(second));
    assert!(io.audio_mut_is_silent(port));
}

/// Marks its first output silent, writes its second, and reports rest when asked.
struct Quiet {
    marked: AudioOutput,
    written: AudioOutput,
    rest: bool,
}

impl<F: Float> Processor<F> for Quiet {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        io.mark_audio_output_silent(self.marked);
        let (_, mut outputs) = io.audio();
        outputs
            .get_mut(self.written)
            .iter_mut()
            .for_each(|plane| plane.fill(F::lit(0.0)));
        if self.rest {
            io.report_rest();
        }
    }
}

#[test]
fn the_views_report_the_outputs_a_call_marked_and_whether_it_rested() {
    let declaration = Declaration::new(Latency::ZERO)
        .audio_output(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [marked, written] = declaration.audio_outputs().indices().unwrap();
    for rest in [false, true] {
        let mut rig = tutti_graph_node::testing::NodeRig::<f32>::new(
            declaration.clone(),
            Box::new(Quiet {
                marked,
                written,
                rest,
            }),
            config(RenderMode::Realtime),
        );
        rig.run(Samples::new(8), at_zero()).unwrap();
        assert!(rig.audio_output_marked_silent(marked));
        assert!(!rig.audio_output_marked_silent(written));
        assert_eq!(rig.rest_reported(), rest);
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
        EventRate::new(Rate::new(1), config(RenderMode::Realtime).max_block()).unwrap(),
    );
    let mut views = PortViews::<f32>::new();
    views.push_event_output(&mut slots, &mut state).unwrap();
    let other = Declaration::new(Latency::ZERO)
        .audio_input(ChannelMap::MONO)
        .build()
        .unwrap();
    let [port] = other.audio_inputs().indices().unwrap();
    let io = Io::new(&mut views, Samples::new(8), at_zero()).unwrap();
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        io.audio_input_is_silent(port)
    }))
    .unwrap_err();
    let text = panic.downcast_ref::<String>().unwrap();
    assert!(text.contains("out of range"), "{text}");
}
