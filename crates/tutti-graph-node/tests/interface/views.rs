//! R78, R79, R52 (the node's side), R40, R83: what a processor is given and what the rig checks.

use crate::config;
use std::sync::{Arc, Mutex};
use tutti_buffers::{ChannelCount, ChannelMap, Float};
use tutti_graph_node::PortIndex;
use tutti_graph_node::testing::{NodeRig, RunError};
use tutti_graph_node::{
    Alignment, Arrival, Declaration, Io, IoError, Node, OutputFrame, PrepareError, Processor,
    RenderConfig, RenderMode,
};
use tutti_units::{Frame, Samples};

fn at_zero() -> OutputFrame {
    OutputFrame::new(
        Frame::ZERO,
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    )
}

fn six() -> ChannelMap {
    ChannelMap::Discrete(ChannelCount::from(6))
}

/// The shapes a call showed: per input then per output, `(channels, frames)`.
type Seen = Arc<Mutex<Vec<(usize, usize)>>>;

/// Records the shape of every view, and fills each output with its port's number.
struct Shapes(Seen);

impl<F: Float> Processor<F> for Shapes {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (inputs, mut outputs) = io.audio();
        let mut seen = self.0.lock().unwrap();
        seen.clear();
        for (_, input) in inputs.iter() {
            seen.push((input.channels().count(), input.frames().get()));
        }
        for (port, mut output) in outputs.iter_mut() {
            seen.push((output.channels().count(), output.frames().get()));
            let marker = F::from_design(port_number(port));
            output.iter_mut().for_each(|plane| plane.fill(marker));
        }
    }
}

fn port_number(port: tutti_graph_node::AudioOutput) -> f64 {
    use tutti_graph_node::PortIndex;
    port.position() as f64 + 1.0
}

#[test]
fn every_view_has_its_ports_width_and_the_blocks_frames_even_for_a_short_block() {
    let declaration = Declaration::builder()
        .audio_input(ChannelMap::MONO)
        .audio_input(six())
        .audio_output(ChannelMap::STEREO)
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let seen = Seen::default();
    let mut rig = NodeRig::<f32>::new(
        declaration,
        Box::new(Shapes(seen.clone())),
        config(RenderMode::Realtime),
    );
    for frames in [64, 17, 1] {
        rig.run(Samples::new(frames), at_zero()).unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            [(1, frames), (6, frames), (2, frames), (1, frames)],
            "{frames} frames"
        );
    }
}

#[test]
fn a_port_with_no_channels_is_an_empty_view() {
    let declaration = Declaration::builder()
        .audio_input(ChannelMap::EMPTY)
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let seen = Seen::default();
    let mut rig = NodeRig::<f64>::new(
        declaration,
        Box::new(Shapes(seen.clone())),
        config(RenderMode::Realtime),
    );
    rig.run(Samples::new(9), at_zero()).unwrap();
    assert_eq!(seen.lock().unwrap()[1], (1, 9));
    assert_eq!(seen.lock().unwrap()[0].0, 0);
}

#[test]
fn each_output_is_as_long_as_the_block_and_carries_its_ports_number() {
    let declaration = Declaration::builder()
        .audio_output(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [first, second] = declaration.audio_outputs().indices().unwrap();
    let mut rig = NodeRig::<f32>::new(
        declaration,
        Box::new(Shapes(Seen::default())),
        config(RenderMode::Realtime),
    );
    rig.run(Samples::new(5), at_zero()).unwrap();
    // Each output is the block's five frames long and carries its port's number.
    assert_eq!(rig.audio_output(first).plane(0), &[1.0; 5]);
    assert_eq!(rig.audio_output(second).plane(0), &[2.0; 5]);
}

/// A node that writes every output sample, with a mutation: it skips one sample or reads before it
/// writes.
#[derive(Clone, Copy)]
enum Mode {
    Writes,
    SkipsLast,
    ReadsFirst,
}

struct Fill(Mode);

impl<F: Float> Processor<F> for Fill {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (_, mut outputs) = io.audio();
        for (_, mut output) in outputs.iter_mut() {
            for plane in output.iter_mut() {
                let end = match self.0 {
                    Mode::SkipsLast => plane.len() - 1,
                    _ => plane.len(),
                };
                for x in &mut plane[..end] {
                    *x = match self.0 {
                        Mode::ReadsFirst => *x * F::from_design(0.5),
                        _ => F::from_design(0.25),
                    };
                }
            }
        }
    }
}

fn fill_node_rig(mode: Mode) -> NodeRig<f32> {
    let declaration = Declaration::builder()
        .audio_output(ChannelMap::STEREO)
        .build()
        .unwrap();
    NodeRig::new(
        declaration,
        Box::new(Fill(mode)),
        config(RenderMode::Realtime),
    )
}

#[test]
fn the_node_rig_poisons_the_outputs_so_a_node_that_skips_a_sample_or_reads_first_is_caught() {
    // Every output is finite after a node that writes every sample, on a full block and on one frame.
    for frames in [64, 1] {
        let mut rig = fill_node_rig(Mode::Writes);
        rig.run(Samples::new(frames), at_zero()).unwrap();
        // The buffer is as long as the block only up to `frames`: scan the block's frames.
        let [out] = rig.declaration().audio_outputs().indices().unwrap();
        let block = rig.audio_output(out).slice(..frames);
        assert!(
            block.iter().all(|p| p.iter().all(|x| x.is_finite())),
            "{frames}"
        );
    }
    // A full block that skips its last sample leaves the poison behind.
    let mut rig = fill_node_rig(Mode::SkipsLast);
    rig.run(Samples::new(64), at_zero()).unwrap();
    assert!(!rig.outputs_finite());
    // A node that reads an output before it writes it propagates the poison.
    let mut rig = fill_node_rig(Mode::ReadsFirst);
    rig.run(Samples::new(64), at_zero()).unwrap();
    assert!(!rig.outputs_finite());
    // A node that writes every sample of a full block leaves nothing behind.
    let mut rig = fill_node_rig(Mode::Writes);
    rig.run(Samples::new(64), at_zero()).unwrap();
    assert!(rig.outputs_finite());
}

#[test]
fn a_block_longer_than_the_largest_is_refused_and_leaves_the_node_rig_as_it_was() {
    let mut rig = fill_node_rig(Mode::Writes);
    rig.run(Samples::new(8), at_zero()).unwrap();
    let [out] = rig.declaration().audio_outputs().indices().unwrap();
    let written: Vec<f32> = rig.audio_output(out).plane(0)[..8].to_vec();
    assert_eq!(
        rig.run(Samples::new(65), at_zero()),
        Err(RunError::BlockTooLong {
            frames: 65,
            max: 64
        })
    );
    assert!(rig.outputs_finite());
    assert_eq!(rig.audio_output(out).plane(0)[..8], written[..]);
}

#[test]
fn a_zero_frame_block_is_refused_and_leaves_the_node_rig_as_it_was() {
    let mut rig = fill_node_rig(Mode::Writes);
    assert_eq!(
        rig.run(Samples::ZERO, at_zero()),
        Err(RunError::Io(IoError::EmptyBlock))
    );
    // Nothing ran, so nothing was poisoned: a rig that has not run is as finite as it began.
    assert!(rig.outputs_finite());
    // After a block the outputs hold what the node wrote; a refused call does not poison them.
    rig.run(Samples::new(8), at_zero()).unwrap();
    let [out] = rig.declaration().audio_outputs().indices().unwrap();
    let written: Vec<f32> = rig.audio_output(out).plane(0)[..8].to_vec();
    assert!(written.iter().all(|x| x.is_finite()));
    assert_eq!(
        rig.run(Samples::ZERO, at_zero()),
        Err(RunError::Io(IoError::EmptyBlock))
    );
    assert!(rig.outputs_finite());
    assert_eq!(rig.audio_output(out).plane(0)[..8], written[..]);
}

/// Panics on its `n`th call.
struct PanicsOn {
    n: u32,
    calls: u32,
}

impl<F: Float> Processor<F> for PanicsOn {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        self.calls += 1;
        let (_, mut outputs) = io.audio();
        for (_, mut output) in outputs.iter_mut() {
            output.iter_mut().for_each(|p| p.fill(F::from_design(0.75)));
        }
        if self.calls == self.n {
            panic!("blown on call {}", self.n);
        }
    }
}

#[test]
fn a_panic_silences_the_node_from_that_block_on_and_counts_one_fault() {
    let declaration = Declaration::builder()
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    let mut rig = NodeRig::<f32>::new(
        declaration,
        Box::new(PanicsOn { n: 3, calls: 0 }),
        config(RenderMode::Realtime),
    );
    for call in 1..=6 {
        rig.run(Samples::new(8), at_zero()).unwrap();
        let block = rig.audio_output(out);
        let expected = if call < 3 { 0.75 } else { 0.0 };
        assert_eq!(block.plane(0), &[expected; 8], "call {call}");
        assert_eq!(rig.panic_message().is_some(), call >= 3, "call {call}");
    }
    assert_eq!(rig.panic_message(), Some("blown on call 3"));
}

/// A node whose `prepare` counts its calls and the configs it saw.
struct Counting {
    prepared: Vec<RenderConfig>,
}

impl<F: Float> Node<F> for Counting {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        self.prepared.push(*config);
        let declaration = Declaration::builder()
            .audio_output(ChannelMap::MONO)
            .build()?;
        Ok((declaration, Box::new(Fill(Mode::Writes))))
    }
}

#[test]
fn prepare_is_called_once_per_processor_with_the_config_the_node_rig_keeps() {
    for mode in [RenderMode::Realtime, RenderMode::Offline] {
        let mut node = Counting {
            prepared: Vec::new(),
        };
        let rig = NodeRig::<f32>::prepare(&mut node, config(mode)).unwrap();
        assert_eq!(node.prepared, [config(mode)]);
        assert_eq!(*rig.config(), config(mode));
        assert_eq!(rig.declaration().audio_outputs().len(), 1);
    }
}

#[test]
fn a_nodes_own_reason_is_kept_as_the_cause() {
    use std::error::Error;
    let error = PrepareError::failed("no such preset");
    assert_eq!(
        error.to_string(),
        "the node could not be prepared: no such preset"
    );
    assert_eq!(
        error.source().map(ToString::to_string).as_deref(),
        Some("no such preset")
    );
    assert_eq!(
        PrepareError::Panicked.to_string(),
        "the node panicked while it was prepared"
    );
}

/// Fills every output with its port's number through the `&mut AudioOutputs` loop, and records the
/// frames of every input through the `&AudioInputs` loop.
struct Loops(Seen);

impl<F: Float> Processor<F> for Loops {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (inputs, mut outputs) = io.audio();
        let mut seen = self.0.lock().unwrap();
        seen.clear();
        for (port, input) in inputs.iter() {
            seen.push((port.position(), input.frames().get()));
        }
        for (port, mut output) in outputs.iter_mut() {
            let marker = F::from_design(port_number(port));
            output.iter_mut().for_each(|plane| plane.fill(marker));
        }
    }
}

#[test]
fn the_audio_inputs_and_outputs_loop_by_reference_in_port_order() {
    let declaration = Declaration::builder()
        .audio_input(ChannelMap::MONO)
        .audio_input(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let seen = Seen::default();
    let mut rig = NodeRig::<f32>::new(
        declaration,
        Box::new(Loops(seen.clone())),
        config(RenderMode::Offline),
    );
    rig.run(Samples::new(5), at_zero()).unwrap();
    assert_eq!(*seen.lock().unwrap(), [(0, 5), (1, 5)]);
    let [first, second] = rig.declaration().audio_outputs().indices().unwrap();
    assert_eq!(rig.audio_output(first).plane(0), &[1.0; 5]);
    assert_eq!(rig.audio_output(second).plane(0), &[2.0; 5]);
}

fn origin() -> OutputFrame {
    OutputFrame::new(
        tutti_units::Frame::ZERO,
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    )
}

#[test]
fn an_audio_view_shorter_than_the_block_is_refused_by_name() {
    let full = tutti_buffers::PlanesBuf::<f32>::zero(
        tutti_buffers::ChannelMap::MONO.channels(),
        Samples::new(8),
    );
    let mut short = tutti_buffers::PlanesBuf::<f32>::zero(
        tutti_buffers::ChannelMap::MONO.channels(),
        Samples::new(4),
    );
    let mut views = tutti_graph_node::PortViews::new();
    views.push_audio_input(full.as_planes(), false).unwrap();
    views.push_audio_output(short.as_planes_mut()).unwrap();
    let refused = Io::new(&mut views, Samples::new(8), origin()).unwrap_err();
    assert_eq!(
        refused,
        IoError::ShortBuffer {
            kind: tutti_graph_node::PortKind::AudioOutput,
            port: 0,
            len: 4,
            frames: 8,
        }
    );
}

#[test]
fn events_past_the_block_or_out_of_order_are_refused_by_name() {
    let at = |offset: usize| tutti_events::Timed {
        offset: Samples::new(offset),
        value: tutti_ump::Ump::default(),
    };
    let late = [at(2), at(9)];
    let mut views = tutti_graph_node::PortViews::<f32>::new();
    views.push_event_input(&late).unwrap();
    let refused = Io::new(&mut views, Samples::new(8), origin()).unwrap_err();
    assert_eq!(
        refused,
        IoError::Events {
            kind: tutti_graph_node::PortKind::EventInput,
            port: 0,
            error: tutti_events::EventsError::OutOfBlock { index: 1 },
        }
    );
    let unsorted = [at(1), at(5), at(3)];
    let mut views = tutti_graph_node::PortViews::<f32>::new();
    views.push_event_input(&unsorted).unwrap();
    let refused = Io::new(&mut views, Samples::new(8), origin()).unwrap_err();
    assert!(matches!(
        refused,
        IoError::Events {
            error: tutti_events::EventsError::Unsorted { index: 2 },
            ..
        }
    ));
}

/// Copies its second input into its first output, one port at a time, and pushes an event at
/// frames 1 and 3.
struct OnePort {
    input: tutti_graph_node::AudioInput,
    output: tutti_graph_node::AudioOutput,
    events: tutti_graph_node::EventOutput,
}

impl Processor<f32> for OnePort {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let mut copied = [[0.0_f32; 4]; 2];
        let input = io.audio_input(self.input);
        for (channel, plane) in copied.iter_mut().enumerate() {
            plane.copy_from_slice(input.plane(channel));
        }
        let mut output = io.audio_output(self.output);
        for (channel, plane) in copied.iter().enumerate() {
            output.plane_mut(channel).copy_from_slice(plane);
        }
        let mut writer = io.event_output(self.events);
        for offset in [1, 3] {
            writer
                .push_at(
                    Samples::new(offset),
                    tutti_ump::Ump::masked([0x2090_0000 | offset as u32, 0, 0, 0]),
                )
                .unwrap();
        }
    }
}

#[test]
fn one_audio_port_at_a_time_reads_and_writes_that_port_and_push_at_places_an_event() {
    let declaration = Declaration::builder()
        .audio_input(ChannelMap::MONO)
        .audio_input(ChannelMap::STEREO)
        .audio_output(ChannelMap::STEREO)
        .event_output(tutti_graph_node::FixedRate::new(2).unwrap())
        .build()
        .unwrap();
    let [_, input] = declaration.audio_inputs().indices().unwrap();
    let [output] = declaration.audio_outputs().indices().unwrap();
    let [events] = declaration.event_outputs().indices().unwrap();
    let mut rig = NodeRig::<f32>::new(
        declaration,
        Box::new(OnePort {
            input,
            output,
            events,
        }),
        config(RenderMode::Realtime),
    );
    let mut planes = rig.audio_input_mut(input);
    planes.plane_mut(0)[..4].copy_from_slice(&[1.0, 2.0, 3.0, 4.0]);
    planes.plane_mut(1)[..4].copy_from_slice(&[-1.0, -2.0, -3.0, -4.0]);
    rig.run(Samples::new(4), at_zero()).unwrap();
    let heard = rig.audio_output(output);
    assert_eq!(heard.plane(0), &[1.0, 2.0, 3.0, 4.0]);
    assert_eq!(heard.plane(1), &[-1.0, -2.0, -3.0, -4.0]);
    let pushed: Vec<(usize, u32)> = rig
        .event_output(events)
        .events(Samples::new(4))
        .iter()
        .map(|event| (event.offset.get(), event.value.words()[0]))
        .collect();
    assert_eq!(pushed, [(1, 0x2090_0001), (3, 0x2090_0003)]);
}
