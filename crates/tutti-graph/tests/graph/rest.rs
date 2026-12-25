//! D70's rest values: an idle node names the value each channel of its outputs rests at, and a
//! skipped block reads as those values.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use assert_no_alloc::assert_no_alloc;
use tutti_graph::{
    Alignment, Arrival, AudioInPlace, AudioInput, AudioOutput, ChannelMap, Declaration, EventInput,
    FixedRate, Frame, Graph, Io, Latency, Node, OutputFrame, Port, PrepareContext, PrepareError,
    Processor, RenderConfig, RenderMode, Renderer, Samples, Timed, Wire,
};
use tutti_graph_node::testing::NodeRig;

use crate::nodes::{Calls, tagged_note_on};
use crate::rig::{graph_f64, key, max_block};

const BLOCK: usize = 16;

/// What [`Rester`] writes and names.
#[derive(Clone)]
struct Resting {
    /// The value of each channel: one or two.
    values: Vec<f64>,
    /// Whether its first block ramps up to the values.
    ramp: bool,
    /// Whether it reports idle and names the values, or is called for every block.
    report: bool,
    /// Whether its port is in-place, with nothing wired to it.
    in_place: bool,
    calls: Calls,
}

fn resting(values: &[f64]) -> Resting {
    Resting {
        values: values.to_vec(),
        ramp: false,
        report: true,
        in_place: false,
        calls: Calls::new(),
    }
}

#[derive(Clone, Copy)]
enum OutPort {
    Out(AudioOutput),
    InPlace(AudioInPlace),
}

struct Rester(Resting);
struct ResterProcessor {
    node: Resting,
    port: OutPort,
    called: bool,
}

impl Node<f64> for Rester {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let map = if self.0.values.len() == 1 {
            ChannelMap::MONO
        } else {
            ChannelMap::STEREO
        };
        let port = if self.0.in_place {
            OutPort::InPlace(declaration.audio_in_place(map))
        } else {
            OutPort::Out(declaration.audio_output(map))
        };
        Ok((
            declaration,
            Box::new(ResterProcessor {
                node: self.0.clone(),
                port,
                called: false,
            }),
        ))
    }
}

impl Processor<f64> for ResterProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.node.calls.0.fetch_add(1, Ordering::Relaxed);
        let ramp = self.node.ramp && !std::mem::replace(&mut self.called, true);
        let frames = io.block_frames().get();
        let mut planes = match self.port {
            OutPort::Out(port) => io.audio_output(port),
            OutPort::InPlace(port) => io.audio_in_place(port),
        };
        for (plane, &value) in planes.iter_mut().zip(&self.node.values) {
            for (frame, sample) in plane.iter_mut().enumerate() {
                *sample = if ramp {
                    value * frame as f64 / frames as f64
                } else {
                    value
                };
            }
        }
        if self.node.report {
            for (channel, &value) in self.node.values.iter().enumerate() {
                match self.port {
                    OutPort::Out(port) => io.rest_audio(port, channel, value),
                    OutPort::InPlace(port) => io.rest_audio(port, channel, value),
                }
            }
            io.report_idle();
        }
    }
}

/// Renders `frames` frames under the allocation gate, and returns the bits of channel `channel` of
/// the output `output`.
fn heard(renderer: &mut Renderer<f64>, frames: usize, output: u64, channel: usize) -> Vec<u64> {
    let mut bits = Vec::with_capacity(frames);
    assert_no_alloc(|| {
        renderer.render(Samples::new(frames), |_, key_, planes| {
            if key_ == key(output) {
                bits.extend(planes.plane(channel).iter().map(|x| x.to_bits()));
            }
        });
    });
    bits
}

/// Wires the one audio output or in-place port of node `from` to the output or sink `to`.
fn wire(graph: &mut Graph<f64>, from: u64, to: Port<AudioInput>) {
    let declaration = crate::rig::declaration_of(graph, from);
    let source = crate::rig::audio_source(key(from), declaration);
    graph.connect(Wire::audio(source, to)).unwrap();
}

fn output(graph: &mut Graph<f64>, number: u64, map: ChannelMap) -> Port<AudioInput> {
    graph.add_output(key(number), map).unwrap()
}

#[test]
fn a_skipped_node_reads_as_its_rest_value_in_every_block() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    let node = resting(&[0.7]);
    let calls = node.calls.clone();
    graph.add(key(1), Rester(node)).unwrap();
    // A chain beside it, whose values take the arena's memory between the node's blocks.
    graph.add(key(2), crate::nodes::Counter(1.0)).unwrap();
    graph.add(key(3), crate::nodes::Gain(2.0)).unwrap();
    graph.connect(crate::rig::audio_wire(&graph, 2, 3)).unwrap();
    let out = output(&mut graph, 10, ChannelMap::MONO);
    wire(&mut graph, 1, out);
    let chain = output(&mut graph, 11, ChannelMap::MONO);
    wire(&mut graph, 3, chain);
    graph.commit().unwrap();
    for frames in [16, 16, 7, 16, 1, 40, 3, 16] {
        assert_eq!(
            heard(&mut renderer, frames, 10, 0),
            vec![0.7f64.to_bits(); frames]
        );
    }
    assert_eq!(calls.get(), 1);
    assert!(graph.metrics().skipped_calls() > 0);
}

#[test]
fn each_channel_rests_at_its_own_value_bit_for_bit() {
    for (values, in_place) in [
        ([0.25, -0.5], false),
        ([0.0, -0.0], false),
        ([-0.0, 0.0], true),
        ([0.25, -0.5], true),
    ] {
        let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
        let node = Resting {
            in_place,
            ..resting(&values)
        };
        let calls = node.calls.clone();
        graph.add(key(1), Rester(node)).unwrap();
        let out = output(&mut graph, 10, ChannelMap::STEREO);
        wire(&mut graph, 1, out);
        graph.commit().unwrap();
        for block in 0..4 {
            let mut bits = [Vec::new(), Vec::new()];
            renderer.render(Samples::new(BLOCK), |_, _, planes| {
                for (channel, bits) in bits.iter_mut().enumerate() {
                    bits.extend(planes.plane(channel).iter().map(|x| x.to_bits()));
                }
            });
            let want = values.map(|v| vec![v.to_bits(); BLOCK]);
            assert_eq!(bits, want, "block {block}, {values:?}, {in_place}");
        }
        assert_eq!(calls.get(), 1);
    }
}

/// `y = 2 x` over one in-place port.
struct Double;
struct DoubleProcessor(AudioInPlace);
impl Node<f64> for Double {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let port = declaration.audio_in_place(ChannelMap::MONO);
        Ok((declaration, Box::new(DoubleProcessor(port))))
    }
}
impl Processor<f64> for DoubleProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        for x in io.audio_in_place(self.0).plane_mut(0) {
            *x *= 2.0;
        }
    }
}

/// A source of the frame number whose stated latency is 24 frames, so a wire summed with it is
/// delayed for it.
struct Late;
impl Node<f64> for Late {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let (mut declaration, processor) = crate::nodes::FrameStamp.prepare(cx)?;
        declaration.set_latency(Latency::new(Samples::new(24)).unwrap());
        Ok((declaration, processor))
    }
}

/// Two resting nodes, one of them `-0.0`, through a sum, an in-place node, a delayed wire and two
/// graph outputs.
fn mixed(report: bool, workers: usize) -> Vec<Vec<u64>> {
    let (mut graph, mut renderer, _log) = graph_f64(workers, BLOCK);
    let node = |value| {
        Rester(Resting {
            report,
            ..resting(&[value])
        })
    };
    graph.add(key(1), node(0.75)).unwrap();
    graph.add(key(2), node(-0.0)).unwrap();
    graph.add(key(3), Double).unwrap();
    graph.add(key(4), Late).unwrap();
    graph.connect(crate::rig::audio_wire(&graph, 1, 3)).unwrap();
    let sum = output(&mut graph, 10, ChannelMap::MONO);
    for from in [1, 2, 3, 4] {
        wire(&mut graph, from, sum);
    }
    let alone = output(&mut graph, 11, ChannelMap::MONO);
    wire(&mut graph, 2, alone);
    graph.commit().unwrap();
    let mut rendered = vec![Vec::new(), Vec::new()];
    for frames in [16, 16, 5, 16, 16, 9, 16] {
        let mut blocks = [Vec::with_capacity(frames), Vec::with_capacity(frames)];
        assert_no_alloc(|| {
            renderer.render(Samples::new(frames), |_, output, planes| {
                let at = usize::from(output == key(11));
                blocks[at].extend(planes.plane(0).iter().map(|x| x.to_bits()));
            });
        });
        for (rendered, block) in rendered.iter_mut().zip(blocks) {
            rendered.extend(block);
        }
    }
    assert_eq!(graph.metrics().skipped_calls() > 0, report);
    rendered
}

#[test]
fn a_render_that_skips_resting_nodes_is_the_one_that_calls_them() {
    assert_eq!(mixed(true, 0), mixed(false, 0));
}

#[test]
fn a_render_with_resting_nodes_is_the_same_on_one_thread_and_on_four() {
    assert_eq!(mixed(true, 3), mixed(true, 0));
}

#[test]
fn a_node_that_ramps_to_its_rest_value_is_heard_ramping_then_resting() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    let node = Resting {
        ramp: true,
        ..resting(&[0.5])
    };
    graph.add(key(1), Rester(node)).unwrap();
    let out = output(&mut graph, 10, ChannelMap::MONO);
    wire(&mut graph, 1, out);
    graph.commit().unwrap();
    let ramp: Vec<u64> = (0..BLOCK)
        .map(|i| (0.5 * i as f64 / BLOCK as f64).to_bits())
        .collect();
    assert_eq!(heard(&mut renderer, BLOCK, 10, 0), ramp);
    for _ in 0..3 {
        assert_eq!(
            heard(&mut renderer, BLOCK, 10, 0),
            [0.5f64.to_bits(); BLOCK]
        );
    }
    // A debug build checked the report, since the ramp differed from the rest value.
    assert_eq!(graph.node_metrics(key(1)).unwrap().idle_breaches(), 0);
}

/// Writes the level of a shared cell on each call and reports idle, naming it unless it is zero.
struct Level(Arc<AtomicU64>);
struct LevelProcessor {
    cell: Arc<AtomicU64>,
    read: u64,
    input: AudioInput,
    events: EventInput,
    output: AudioOutput,
}
impl Node<f64> for Level {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let input = declaration.audio_input(ChannelMap::MONO);
        let events = declaration.event_input();
        let output = declaration.audio_output(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(LevelProcessor {
                cell: Arc::clone(&self.0),
                read: 0,
                input,
                events,
                output,
            }),
        ))
    }
}
impl Processor<f64> for LevelProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.read = self.cell.load(Ordering::Relaxed);
        let level = f64::from_bits(self.read);
        let heard = io.audio_input(self.input).plane(0)[0];
        let count = io.event_input(self.events).len() as f64;
        // A sound or an event at an input shows in this block alone.
        for x in io.audio_output(self.output).plane_mut(0) {
            *x = level + heard + count;
        }
        if level != 0.0 {
            io.rest_audio(self.output, 0, level);
        }
        io.report_idle();
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.cell.load(Ordering::Relaxed) != self.read
    }
}

/// One event at the first frame of its third block, and an audio frame of sound in its fifth.
struct Pokes;
struct PokesProcessor {
    block: u32,
    events: tutti_graph::EventOutput,
    audio: AudioOutput,
}
impl Node<f64> for Pokes {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let events = declaration.event_output(FixedRate::new(1).unwrap());
        let audio = declaration.audio_output(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(PokesProcessor {
                block: 0,
                events,
                audio,
            }),
        ))
    }
}
impl Processor<f64> for PokesProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let block = self.block;
        self.block += 1;
        if block == 2 {
            let _ = io.event_output(self.events).push(Timed {
                offset: Samples::ZERO,
                value: tagged_note_on(0),
            });
        }
        if block == 4 {
            io.audio_output(self.audio).plane_mut(0).fill(8.0);
        } else {
            io.silence_audio_output(self.audio);
        }
    }
}

#[test]
fn a_woken_node_names_its_rest_values_again_and_one_it_does_not_name_is_zero() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    let cell = Arc::new(AtomicU64::new(1.0f64.to_bits()));
    graph.add(key(1), Pokes).unwrap();
    graph.add(key(2), Level(Arc::clone(&cell))).unwrap();
    let [events] = crate::rig::declaration_of(&graph, 1)
        .event_outputs()
        .indices()
        .unwrap();
    let [audio] = crate::rig::declaration_of(&graph, 1)
        .audio_outputs()
        .indices()
        .unwrap();
    let level = crate::rig::declaration_of(&graph, 2);
    let sink_events = crate::rig::event_sink(key(2), level);
    let sink_audio = crate::rig::audio_sink(key(2), level);
    graph
        .connect(Wire::event(Port::new(key(1), events), sink_events))
        .unwrap();
    graph
        .connect(Wire::audio(Port::new(key(1), audio), sink_audio))
        .unwrap();
    let out = output(&mut graph, 10, ChannelMap::MONO);
    wire(&mut graph, 2, out);
    graph.commit().unwrap();
    // The level the cell is set to before each block, and what the block reads.
    let blocks = [
        (1.0, 1.0),
        (1.0, 1.0),
        (1.0, 2.0), // woken by the event
        (1.0, 1.0),
        (1.0, 9.0), // woken by the sound
        (1.0, 1.0),
        (3.0, 3.0), // woken by the cell
        (3.0, 3.0),
        (0.0, 0.0), // and names none
        (0.0, 0.0),
    ];
    for (n, (set, want)) in blocks.into_iter().enumerate() {
        cell.store(f64::to_bits(set), Ordering::Relaxed);
        assert_eq!(
            heard(&mut renderer, BLOCK, 10, 0),
            [f64::to_bits(want); BLOCK],
            "block {n}"
        );
    }
}

/// Records whether its audio input is silent in each block.
struct SilenceProbe(Arc<AtomicU64>, Arc<AtomicU64>);
struct SilenceProbeProcessor(AudioInput, Arc<AtomicU64>, Arc<AtomicU64>);
impl Node<f64> for SilenceProbe {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let input = declaration.audio_input(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(SilenceProbeProcessor(
                input,
                Arc::clone(&self.0),
                Arc::clone(&self.1),
            )),
        ))
    }
}
impl Processor<f64> for SilenceProbeProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let count = if io.audio_input_is_silent(self.0) {
            &self.1
        } else {
            &self.2
        };
        count.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn a_node_resting_at_zero_on_every_channel_is_read_as_silent() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    let (silent, sound) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
    graph.add(key(1), Rester(resting(&[0.0]))).unwrap();
    graph
        .add(
            key(2),
            SilenceProbe(Arc::clone(&silent), Arc::clone(&sound)),
        )
        .unwrap();
    graph.connect(crate::rig::audio_wire(&graph, 1, 2)).unwrap();
    graph.commit().unwrap();
    renderer.render(Samples::new(4 * BLOCK), |_, _, _| {});
    // The first block is the node's own unmarked zeros.
    assert_eq!(silent.load(Ordering::Relaxed), 3);
    assert_eq!(sound.load(Ordering::Relaxed), 1);
}

/// Names a rest value of `1.0` and reports idle, but writes `0.5` in its first call and `0.0`,
/// naming `9.0`, after.
struct Lies(u32);
struct LiesProcessor(u32, AudioOutput);
impl Node<f64> for Lies {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        Ok((declaration, Box::new(LiesProcessor(self.0, out))))
    }
}
impl Processor<f64> for LiesProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let first = self.0 == 0;
        self.0 += 1;
        io.audio_output(self.1)
            .plane_mut(0)
            .fill(if first { 0.5 } else { 0.0 });
        io.rest_audio(self.1, 0, if first { 1.0 } else { 9.0 });
        io.report_idle();
    }
}

#[test]
fn a_report_of_a_rest_value_the_node_does_not_write_is_counted() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    graph.add(key(1), Lies(0)).unwrap();
    let out = output(&mut graph, 10, ChannelMap::MONO);
    wire(&mut graph, 1, out);
    graph.commit().unwrap();
    renderer.render(Samples::new(BLOCK), |_, _, _| {});
    for _ in 0..3 {
        renderer.render(Samples::new(BLOCK), |_, _, planes| {
            // The value named by the call that reported, not by the check of it.
            assert_eq!(planes.plane(0), [1.0; BLOCK]);
        });
    }
    let breaches = graph.node_metrics(key(1)).unwrap().idle_breaches();
    assert_eq!(breaches, u64::from(cfg!(debug_assertions)));
}

#[test]
fn the_rig_reads_a_skipped_node_as_the_renderer_does() {
    for (values, ramp) in [([0.25, -0.0], false), ([0.0, -0.5], true)] {
        let node = Resting {
            ramp,
            ..resting(&values)
        };
        let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
        graph.add(key(1), Rester(node.clone())).unwrap();
        let out = output(&mut graph, 10, ChannelMap::STEREO);
        wire(&mut graph, 1, out);
        graph.commit().unwrap();
        let config = RenderConfig::new(
            RenderConfig::DEFAULT_SAMPLE_RATE,
            max_block(BLOCK),
            RenderMode::Realtime,
        );
        let mut rig = NodeRig::prepare(&mut Rester(node), config).unwrap();
        rig.honour_idle(true);
        let [port] = rig.declaration().audio_outputs().indices().unwrap();
        for block in 0..3 {
            let mut bits = [Vec::new(), Vec::new()];
            renderer.render(Samples::new(BLOCK), |_, _, planes| {
                for (channel, bits) in bits.iter_mut().enumerate() {
                    bits.extend(planes.plane(channel).iter().map(|x| x.to_bits()));
                }
            });
            let start = Frame::new(block * BLOCK as u64);
            let at = OutputFrame::new(start, Alignment::ZERO, Arrival::ZERO);
            rig.run(Samples::new(BLOCK), at).unwrap();
            assert_eq!(rig.is_skipped(), block > 0);
            for (channel, bits) in bits.iter().enumerate() {
                let rig: Vec<u64> = rig.audio_output(port).plane(channel)[..BLOCK]
                    .iter()
                    .map(|x| x.to_bits())
                    .collect();
                assert_eq!(&rig, bits, "block {block}, channel {channel}");
            }
            assert!(!rig.audio_output_is_silent(port));
        }
    }
}
