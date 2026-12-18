//! R82, D49: a port index means a position in its own node's table, checked the same in every build.

use crate::config;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::testing::Rig;
use tutti_graph_node::{
    Alignment, Arrival, AudioInput, AudioOutput, Declaration, EventCapacity, EventInput,
    EventOutput, Io, OutputFrame, Processor, RenderMode,
};
use tutti_units::{Frame, Latency, Samples};

fn at_zero() -> OutputFrame {
    OutputFrame::new(
        Frame::ZERO,
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    )
}

/// A node with one port of each kind.
fn narrow() -> Declaration {
    Declaration::new(Latency::ZERO)
        .audio_input(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .event_input()
        .event_output(EventCapacity::new(4).unwrap())
        .build()
        .unwrap()
}

/// A node with two ports of each kind, whose second index is out of range for a node of one.
fn wide() -> Declaration {
    Declaration::new(Latency::ZERO)
        .audio_input(ChannelMap::MONO)
        .audio_input(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .event_input()
        .event_input()
        .event_output(EventCapacity::new(4).unwrap())
        .event_output(EventCapacity::new(4).unwrap())
        .build()
        .unwrap()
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
    event_inputs: EventInput,
    event_outputs: EventOutput,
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
            Call::BlockInput => drop(io.block(self.input, self.own_output)),
            Call::BlockOutput => drop(io.block(self.own_input, self.output)),
            Call::EventsIn => drop(io.event_input(self.event_inputs)),
            Call::EventsOut => drop(io.event_output(self.event_outputs)),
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
    let [_, input] = wide().audio_inputs().indices().unwrap();
    let [_, output] = wide().audio_outputs().indices().unwrap();
    let [_, event_inputs] = wide().event_inputs().indices().unwrap();
    let [_, event_outputs] = wide().event_outputs().indices().unwrap();
    let [own_input] = narrow().audio_inputs().indices().unwrap();
    let [own_output] = narrow().audio_outputs().indices().unwrap();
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
            event_inputs,
            event_outputs,
            own_input,
            own_output,
        };
        let mut rig = Rig::<f32>::new(narrow(), Box::new(stale), config(RenderMode::Realtime));
        // A bystander of the same shape renders its analytic figure every block.
        let mut bystander = Rig::<f32>::new(
            narrow(),
            Box::new(Constant(0.25)),
            config(RenderMode::Realtime),
        );
        let [out] = rig.declaration().audio_outputs().indices().unwrap();
        for block in 1..=3 {
            rig.run(Samples::new(8), at_zero()).unwrap();
            bystander.run(Samples::new(8), at_zero()).unwrap();
            assert_eq!(rig.faults(), 1, "{call:?} block {block}");
            assert_eq!(
                rig.audio_output(out).plane(0),
                &[0.0; 8],
                "{call:?} block {block}"
            );
            assert_eq!(bystander.faults(), 0);
            assert_eq!(bystander.audio_output(out).plane(0), &[0.25; 8]);
        }
        let message = rig.panic_message().unwrap();
        assert!(message.contains("out of range"), "{call:?}: {message}");
    }
}

#[test]
fn an_index_that_is_in_range_names_this_nodes_own_port_at_that_position() {
    // Node A's second output, named by an index of B's declaration, is A's own port 1.
    let [_, second] = wide().audio_outputs().indices().unwrap();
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
    let mut a = Rig::<f32>::new(
        wide(),
        Box::new(WritesSecond(second)),
        config(RenderMode::Realtime),
    );
    let mut b = Rig::<f32>::new(
        wide(),
        Box::new(Constant(7.0)),
        config(RenderMode::Realtime),
    );
    b.run(Samples::new(8), at_zero()).unwrap();
    a.run(Samples::new(8), at_zero()).unwrap();
    let [a0, a1] = a.declaration().audio_outputs().indices().unwrap();
    assert_eq!(a.faults(), 0);
    assert_eq!(a.audio_output(a0).plane(0), &[0.0; 8]);
    assert_eq!(a.audio_output(a1).plane(0), &[1.0; 8]);
    // No cell of the other node's runs changed.
    let [b0, b1] = b.declaration().audio_outputs().indices().unwrap();
    assert_eq!(b.audio_output(b0).plane(0), &[7.0; 8]);
    assert_eq!(b.audio_output(b1).plane(0), &[7.0; 8]);
}

#[test]
fn the_check_is_one_comparison_with_no_build_dependent_branch() {
    let source = include_str!("../../src/io.rs");
    for needle in ["debug_assert", "debug_assertions", "cfg!(", "cfg(debug"] {
        assert!(!source.contains(needle), "io.rs contains {needle}");
    }
    // Every lookup goes through the one checked entry, a `get` against the table's own length.
    assert!(source.contains("match table.get(port)"));
    assert!(source.contains("match table.get_mut(port)"));
}
