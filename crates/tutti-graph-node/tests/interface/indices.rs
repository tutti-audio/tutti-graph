//! R82, D49: a port index means a position in its own node's table, checked the same in every build.
//!
//! "The same in every build" is run, not read: the panic of an out-of-range index is asserted here, and
//! `cargo nextest run --release` runs these tests in the profile where a `debug_assert` would be gone.

use crate::config;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, AudioInput, AudioOutput, Declaration, EventInput, EventOutput, FixedRate,
    Io, OutputFrame, Processor, RenderMode,
};
use tutti_units::{Frame, Samples};

fn output_frame_zero() -> OutputFrame {
    OutputFrame::new(
        Frame::ZERO,
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    )
}

/// A node with one port of each kind.
fn narrow_declaration() -> Declaration {
    let mut declaration = Declaration::new();
    declaration.audio_input(ChannelMap::MONO);
    declaration.audio_output(ChannelMap::MONO);
    declaration.event_input();
    declaration.event_output(FixedRate::new(4).unwrap());
    declaration
}

/// A node with two ports of each kind, whose second index is out of range for a node of one.
fn wide_declaration() -> Declaration {
    let mut declaration = Declaration::new();
    for _ in 0..2 {
        declaration.audio_input(ChannelMap::MONO);
        declaration.audio_output(ChannelMap::MONO);
        declaration.event_input();
        declaration.event_output(FixedRate::new(4).unwrap());
    }
    declaration
}

#[derive(Clone, Copy, Debug)]
enum Call {
    Get,
    GetMut,
    BlockInput,
    BlockOutput,
    EventsIn,
    EventsOut,
}

/// Calls one lookup with indices that came from another node's declaration.
struct Stale {
    call: Call,
    input: AudioInput,
    output: AudioOutput,
    event_input: EventInput,
    event_output: EventOutput,
    own_input: AudioInput,
    own_output: AudioOutput,
}

impl<F: Float> Processor<F> for Stale {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        // Write something first, so a node that panics late still shows silence from the fuse.
        {
            let (_, mut outputs) = io.audio();
            for (_, mut out) in outputs.iter_mut() {
                out.iter_mut().for_each(|p| p.fill(F::from_design(0.5)));
            }
        }
        match self.call {
            Call::Get => drop(io.audio().0.get(self.input)),
            Call::GetMut => drop(io.audio().1.get_mut(self.output)),
            Call::BlockInput => drop(io.audio_block(self.input, self.own_output)),
            Call::BlockOutput => drop(io.audio_block(self.own_input, self.output)),
            Call::EventsIn => drop(io.event_input(self.event_input)),
            Call::EventsOut => drop(io.event_output(self.event_output)),
        }
    }
}

/// A node that writes `value` to every output sample.
struct Constant(f64);

impl<F: Float> Processor<F> for Constant {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (_, mut outputs) = io.audio();
        for (_, mut out) in outputs.iter_mut() {
            out.iter_mut().for_each(|p| p.fill(F::from_design(self.0)));
        }
    }
}

#[test]
fn an_out_of_range_index_panics_in_that_call_and_the_fuse_silences_the_node_alone() {
    let [_, input] = wide_declaration().audio_inputs().indices().unwrap();
    let [_, output] = wide_declaration().audio_outputs().indices().unwrap();
    let [_, event_input] = wide_declaration().event_inputs().indices().unwrap();
    let [_, event_output] = wide_declaration().event_outputs().indices().unwrap();
    let [own_input] = narrow_declaration().audio_inputs().indices().unwrap();
    let [own_output] = narrow_declaration().audio_outputs().indices().unwrap();
    for call in [
        Call::Get,
        Call::GetMut,
        Call::BlockInput,
        Call::BlockOutput,
        Call::EventsIn,
        Call::EventsOut,
    ] {
        let stale = Stale {
            call,
            input,
            output,
            event_input,
            event_output,
            own_input,
            own_output,
        };
        let mut rig = NodeRig::<f32>::new(
            narrow_declaration(),
            Box::new(stale),
            config(RenderMode::Realtime),
        )
        .unwrap();
        // A bystander of the same shape renders its analytic figure every block.
        let mut bystander = NodeRig::<f32>::new(
            narrow_declaration(),
            Box::new(Constant(0.25)),
            config(RenderMode::Realtime),
        )
        .unwrap();
        let [out] = rig.declaration().audio_outputs().indices().unwrap();
        for block in 1..=3 {
            rig.run(Samples::new(8), output_frame_zero()).unwrap();
            bystander.run(Samples::new(8), output_frame_zero()).unwrap();
            assert!(rig.panic_message().is_some(), "{call:?} block {block}");
            assert_eq!(
                rig.audio_output(out).plane(0),
                &[0.0; 8],
                "{call:?} block {block}"
            );
            assert!(bystander.panic_message().is_none());
            assert_eq!(bystander.audio_output(out).plane(0), &[0.25; 8]);
        }
        let message = rig.panic_message().unwrap();
        assert!(message.contains("out of range"), "{call:?}: {message}");
    }
}

#[test]
fn an_index_that_is_in_range_names_this_nodes_own_port_at_that_position() {
    // Node A's second output, named by an index of B's declaration, is A's own port 1.
    let [_, second] = wide_declaration().audio_outputs().indices().unwrap();
    struct WritesSecond(AudioOutput);
    impl<F: Float> Processor<F> for WritesSecond {
        fn process(&mut self, io: &mut Io<'_, '_, F>) {
            let (_, mut outputs) = io.audio();
            for (_, mut out) in outputs.iter_mut() {
                out.iter_mut().for_each(|p| p.fill(F::from_design(0.0)));
            }
            outputs
                .get_mut(self.0)
                .iter_mut()
                .for_each(|p| p.fill(F::from_design(1.0)));
        }
    }
    let mut a = NodeRig::<f32>::new(
        wide_declaration(),
        Box::new(WritesSecond(second)),
        config(RenderMode::Realtime),
    )
    .unwrap();
    let mut b = NodeRig::<f32>::new(
        wide_declaration(),
        Box::new(Constant(7.0)),
        config(RenderMode::Realtime),
    )
    .unwrap();
    b.run(Samples::new(8), output_frame_zero()).unwrap();
    a.run(Samples::new(8), output_frame_zero()).unwrap();
    let [a0, a1] = a.declaration().audio_outputs().indices().unwrap();
    assert!(a.panic_message().is_none());
    assert_eq!(a.audio_output(a0).plane(0), &[0.0; 8]);
    assert_eq!(a.audio_output(a1).plane(0), &[1.0; 8]);
    // No cell of the other node's buffers changed.
    let [b0, b1] = b.declaration().audio_outputs().indices().unwrap();
    assert_eq!(b.audio_output(b0).plane(0), &[7.0; 8]);
    assert_eq!(b.audio_output(b1).plane(0), &[7.0; 8]);
}
