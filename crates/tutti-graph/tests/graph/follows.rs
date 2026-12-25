//! `Io::output_follows_on`: whether a node's output frames continue the last block it processed,
//! over graphs whose latency changes, whose nodes are skipped and whose arrivals pass the
//! alignment. Every expected frame is written out from the latencies of the graph.

use crate::rig::{BLOCK, PremadeNode, declaration_with_latency, key, max_block};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use tutti_graph::Declaration;
use tutti_graph::{
    AudioInput, AudioOutput, ChannelMap, Frame, Graph, GraphParts, Io, LogDrain, Node, Port,
    PrepareContext, PrepareError, Processor, Renderer, Samples, Wire,
};

const B: u64 = BLOCK as u64;

/// What one call of a probe read: the output frame and whether it followed on.
type Reading = (u64, bool);

/// The readings of a probe's calls, written by the audio thread with no lock: the frame and the
/// flag of call `n` packed into one cell.
struct Readings {
    calls: AtomicUsize,
    cells: [AtomicU64; 64],
}

impl Readings {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            cells: std::array::from_fn(|_| AtomicU64::new(0)),
        })
    }

    fn record<F: tutti_graph::Float>(&self, io: &Io<'_, '_, F>) {
        let n = self.calls.fetch_add(1, Ordering::Relaxed);
        let packed = io.output_frame().get() << 1 | u64::from(io.output_follows_on());
        self.cells[n].store(packed, Ordering::Relaxed);
    }

    fn all(&self) -> Vec<Reading> {
        (0..self.calls.load(Ordering::Relaxed))
            .map(|n| {
                let packed = self.cells[n].load(Ordering::Relaxed);
                (packed >> 1, packed & 1 == 1)
            })
            .collect()
    }
}

/// The ports of a probe: a mono input and output, and a latency it declares.
struct Probe {
    key: u64,
    input: AudioInput,
    output: AudioOutput,
}

/// Adds under `number` a node of `latency` frames that passes its input through and records what
/// each call reads.
fn probe(graph: &mut Graph<f32>, number: u64, latency: usize) -> (Probe, Arc<Readings>) {
    let mut declaration = declaration_with_latency(latency);
    let input = declaration.audio_input(ChannelMap::MONO);
    let output = declaration.audio_output(ChannelMap::MONO);
    let readings = Readings::new();
    let seen = readings.clone();
    graph
        .add(
            key(number),
            PremadeNode::new(declaration, move |io| {
                seen.record(io);
                let mut block = io.audio_block(input, output);
                let (from, mut to) = block.split();
                to.plane_mut(0).copy_from_slice(from.plane(0));
            }),
        )
        .unwrap();
    let probe = Probe {
        key: number,
        input,
        output,
    };
    (probe, readings)
}

fn link(from: &Probe, to: &Probe) -> Wire {
    Wire::audio(
        Port::new(key(from.key), from.output),
        Port::new(key(to.key), to.input),
    )
}

fn speaker(graph: &mut Graph<f32>, number: u64, from: &Probe) {
    let sink = graph.add_output(key(number), ChannelMap::MONO).unwrap();
    graph
        .connect(Wire::audio(Port::new(key(from.key), from.output), sink))
        .unwrap();
}

fn parts(workers: usize) -> (Graph<f32>, Renderer<f32>, LogDrain) {
    let GraphParts {
        graph,
        renderer,
        log,
        ..
    } = Graph::<f32>::builder()
        .max_block(max_block(BLOCK))
        .workers(workers)
        .build()
        .unwrap();
    (graph, renderer, log)
}

fn blocks(renderer: &mut Renderer<f32>, count: usize) {
    for _ in 0..count {
        assert_no_alloc::assert_no_alloc(|| renderer.render(Samples::new(BLOCK), |_, _, _| {}));
    }
}

/// The readings of the five nodes of [`latency_change`]: the source, the node above the change,
/// the node below it, the node on the other branch and the other branch's second node.
struct Change {
    source: Vec<Reading>,
    above: Vec<Reading>,
    below: Vec<Reading>,
    side: Vec<Reading>,
    carried: Vec<Reading>,
}

/// The latency of the node the second commit puts in.
const LATE: u64 = 40;

/// ```text
/// 1 source -> 2 above -> [3 latency 40] -> 4 below -> output
/// 5 side (latency `side_latency`) -> 6 carried -> output
/// ```
///
/// Blocks 0..3 without node 3, blocks 3..6 with it, block 6 after a commit that changes no
/// latency, and blocks 7..9 without node 3 again.
fn latency_change(side_latency: usize, workers: usize) -> Change {
    let (mut graph, mut renderer, _log) = parts(workers);
    let (source, source_readings) = probe(&mut graph, 1, 0);
    let (above, above_readings) = probe(&mut graph, 2, 0);
    let (below, below_readings) = probe(&mut graph, 4, 0);
    let (side, side_readings) = probe(&mut graph, 5, side_latency);
    let (carried, carried_readings) = probe(&mut graph, 6, 0);
    graph.connect(link(&source, &above)).unwrap();
    graph.connect(link(&above, &below)).unwrap();
    graph.connect(link(&side, &carried)).unwrap();
    speaker(&mut graph, 10, &below);
    speaker(&mut graph, 11, &carried);
    graph.commit().unwrap();
    blocks(&mut renderer, 3);

    let (late, _) = probe(&mut graph, 3, LATE as usize);
    assert!(graph.disconnect(link(&above, &below)).unwrap());
    graph.connect(link(&above, &late)).unwrap();
    graph.connect(link(&late, &below)).unwrap();
    graph.commit().unwrap();
    blocks(&mut renderer, 3);
    graph.reclaim();

    let (_unwired, _) = probe(&mut graph, 7, 0);
    graph.commit().unwrap();
    blocks(&mut renderer, 1);
    graph.reclaim();

    graph.remove(key(3)).unwrap();
    graph.connect(link(&above, &below)).unwrap();
    graph.commit().unwrap();
    blocks(&mut renderer, 2);

    Change {
        source: source_readings.all(),
        above: above_readings.all(),
        below: below_readings.all(),
        side: side_readings.all(),
        carried: carried_readings.all(),
    }
}

/// The readings of 9 blocks of a node whose output frame is `f + ahead` without node 3 and
/// `f + with` in blocks 3..7, where it is in the graph: it follows on in every block but the first
/// and, when the two differ, the two that the frame moves in.
fn expected(ahead: u64, with: u64) -> Vec<Reading> {
    (0..9)
        .map(|block| {
            let late_in = (3..7).contains(&block);
            let frame = block * B + if late_in { with } else { ahead };
            let moved = ahead != with && (block == 3 || block == 7);
            (frame, block != 0 && !moved)
        })
        .collect()
}

#[test]
fn a_latency_change_that_moves_the_alignment_breaks_every_node_it_moves_and_no_other() {
    for workers in [0, 3] {
        // The side branch has no latency: the alignment goes from 0 to 40 with node 3. The node
        // below it arrives 40 later too, so its frame stays `f`; every other node moves 40 on.
        let change = latency_change(0, workers);
        assert_eq!(change.below, expected(0, 0), "below, {workers} workers");
        for (name, readings) in [
            ("source", change.source),
            ("above", change.above),
            ("side", change.side),
        ] {
            assert_eq!(readings, expected(0, LATE), "{name}, {workers} workers");
        }
        // Output 11 is aligned with the other, so its branch moves with the alignment too.
        assert_eq!(change.carried, expected(0, LATE), "{workers} workers");
    }
}

#[test]
fn a_latency_change_under_the_alignment_breaks_only_what_arrives_later_for_it() {
    for workers in [0, 3] {
        // The side branch has 100 frames, so the alignment is 100 with node 3 and without it.
        let change = latency_change(100, workers);
        assert_eq!(change.below, expected(100, 100 - LATE), "{workers} workers");
        assert_eq!(change.source, expected(100, 100), "{workers} workers");
        assert_eq!(change.above, expected(100, 100), "{workers} workers");
        assert_eq!(change.side, expected(100, 100), "{workers} workers");
        assert_eq!(change.carried, expected(0, 0), "{workers} workers");
    }
}

/// A source that reports idle while `idle` is set, over silence or, with `sounding` set, over sound
/// in the call that reports.
struct Sleeper {
    idle: Arc<AtomicBool>,
    wake: Arc<AtomicBool>,
    sounding: bool,
    readings: Arc<Readings>,
}

struct SleeperProcessor {
    node: Sleeper,
    output: AudioOutput,
    reported: bool,
}

impl Node<f32> for Sleeper {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = declaration_with_latency(0);
        declaration.audio_input(ChannelMap::MONO);
        let output = declaration.audio_output(ChannelMap::MONO);
        let node = Sleeper {
            idle: self.idle.clone(),
            wake: self.wake.clone(),
            sounding: self.sounding,
            readings: self.readings.clone(),
        };
        Ok((
            declaration,
            Box::new(SleeperProcessor {
                node,
                output,
                reported: false,
            }),
        ))
    }
}

impl Processor<f32> for SleeperProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        self.node.readings.record(io);
        let idle = self.node.idle.load(Ordering::Relaxed);
        // Sound only in the call that reports first, so a debug build checks the report.
        let sound = idle && self.node.sounding && !self.reported;
        self.reported = idle;
        io.audio_output(self.output)
            .plane_mut(0)
            .fill(if sound { 0.5 } else { 0.0 });
        if idle {
            io.report_idle();
        }
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.node.wake.swap(false, Ordering::Relaxed)
    }
}

/// A sleeper under key 1, wired to output 10, with its switches.
fn sleeper(graph: &mut Graph<f32>, sounding: bool) -> (Probe, Sleeper) {
    let node = Sleeper {
        idle: Arc::new(AtomicBool::new(false)),
        wake: Arc::new(AtomicBool::new(false)),
        sounding,
        readings: Readings::new(),
    };
    let handles = Sleeper {
        idle: node.idle.clone(),
        wake: node.wake.clone(),
        sounding,
        readings: node.readings.clone(),
    };
    let declaration = graph.add(key(1), node).unwrap();
    let [input] = declaration.audio_inputs().indices().unwrap();
    let [output] = declaration.audio_outputs().indices().unwrap();
    let ports = Probe {
        key: 1,
        input,
        output,
    };
    speaker(graph, 10, &ports);
    (ports, handles)
}

#[test]
fn the_first_block_after_a_skip_does_not_follow_on_and_the_next_does() {
    for workers in [0, 3] {
        let (mut graph, mut renderer, _log) = parts(workers);
        let (_, node) = sleeper(&mut graph, false);
        graph.commit().unwrap();
        blocks(&mut renderer, 2);
        // Block 2 reports idle; blocks 3 and 4 are skipped; block 5 wakes.
        node.idle.store(true, Ordering::Relaxed);
        blocks(&mut renderer, 1);
        blocks(&mut renderer, 2);
        node.idle.store(false, Ordering::Relaxed);
        node.wake.store(true, Ordering::Relaxed);
        blocks(&mut renderer, 2);
        // Block 7 reports idle and is woken at once: no block is skipped.
        node.idle.store(true, Ordering::Relaxed);
        blocks(&mut renderer, 1);
        node.idle.store(false, Ordering::Relaxed);
        node.wake.store(true, Ordering::Relaxed);
        blocks(&mut renderer, 1);
        assert_eq!(
            node.readings.all(),
            [
                (0, false),
                (B, true),
                (2 * B, true),
                (5 * B, false),
                (6 * B, true),
                (7 * B, true),
                (8 * B, true),
            ],
            "{workers} workers"
        );
    }
}

/// A debug build calls a node that reported idle over sound once more in place of its first skip.
/// That call counts as the skip it stands for, so the next one does not follow on, as in a release
/// build, which skips the block.
#[test]
fn the_block_after_the_one_a_debug_build_checks_does_not_follow_on() {
    let (mut graph, mut renderer, _log) = parts(0);
    let (_, node) = sleeper(&mut graph, true);
    graph.commit().unwrap();
    blocks(&mut renderer, 1);
    // Block 1 reports idle over sound; block 2 is checked or skipped; block 3 wakes.
    node.idle.store(true, Ordering::Relaxed);
    blocks(&mut renderer, 2);
    node.idle.store(false, Ordering::Relaxed);
    node.wake.store(true, Ordering::Relaxed);
    blocks(&mut renderer, 1);
    let checked = cfg!(debug_assertions).then_some((2 * B, true));
    let want: Vec<Reading> = [(0, false), (B, true)]
        .into_iter()
        .chain(checked)
        .chain([(3 * B, false)])
        .collect();
    assert_eq!(node.readings.all(), want);
}

/// A skip and a latency change that cancel in the frames: the node was skipped for one block, and
/// the commit moved its output frame one block back, so it starts where its last call ended.
#[test]
fn a_skip_reads_as_a_break_although_a_latency_change_brings_the_frame_back() {
    let (mut graph, mut renderer, _log) = parts(0);
    let (sleeper_ports, node) = sleeper(&mut graph, false);
    // A branch of 64 frames, which holds the alignment at 64 throughout.
    let (long, _) = probe(&mut graph, 2, 64);
    speaker(&mut graph, 11, &long);
    graph.commit().unwrap();
    node.idle.store(true, Ordering::Relaxed);
    // Block 0 reports; block 1 is skipped.
    blocks(&mut renderer, 2);
    node.idle.store(false, Ordering::Relaxed);
    node.wake.store(true, Ordering::Relaxed);
    let (early, _) = probe(&mut graph, 3, BLOCK);
    graph.connect(link(&early, &sleeper_ports)).unwrap();
    graph.commit().unwrap();
    blocks(&mut renderer, 2);
    assert_eq!(
        node.readings.all(),
        [(64, false), (2 * B + 64 - B, false), (3 * B + 64 - B, true)]
    );
}

/// A node with no path to an output arrives after the alignment: its frame stays at 0 until the
/// render is as far in as it is late.
#[test]
fn a_node_that_arrives_after_the_alignment_follows_on_once_its_frame_leaves_0() {
    let (mut graph, mut renderer, _log) = parts(0);
    let (late, _) = probe(&mut graph, 1, 40);
    let (tap, readings) = probe(&mut graph, 2, 0);
    graph.connect(link(&late, &tap)).unwrap();
    graph.commit().unwrap();
    blocks(&mut renderer, 5);
    assert_eq!(
        readings.all(),
        [
            (0, false),
            (0, false),
            (0, false),
            (3 * B - 40, false),
            (4 * B - 40, true),
        ]
    );
}

/// The output frame [`Alarm`] has something to do at: not a block's first at 64 frames a block.
const AT: u64 = 1_000 + 37;

/// A node that is silent but for one frame of sound at the output frame [`AT`]. Where `sleeps`,
/// it reports idle and wakes for the block that reaches that frame.
struct Alarm {
    sleeps: bool,
    calls: Arc<AtomicUsize>,
}

struct AlarmProcessor {
    sleeps: bool,
    rung: bool,
    calls: Arc<AtomicUsize>,
    output: AudioOutput,
}

impl Node<f32> for Alarm {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let _ = declaration.audio_input(ChannelMap::MONO);
        let output = declaration.audio_output(ChannelMap::MONO);
        let processor = AlarmProcessor {
            sleeps: self.sleeps,
            rung: false,
            calls: self.calls.clone(),
            output,
        };
        Ok((declaration, Box::new(processor)))
    }
}

impl Processor<f32> for AlarmProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let (from, frames) = (io.output_frame().get(), io.block_frames().get());
        let mut output = io.audio_output(self.output);
        let out = output.plane_mut(0);
        out.fill(0.0);
        if (from..from + frames as u64).contains(&AT) {
            out[(AT - from) as usize] = 0.5;
            self.rung = true;
        }
        if self.sleeps {
            io.report_idle();
        }
    }

    fn wakes(&mut self, output_frame: Frame, block_frames: Samples) -> bool {
        !self.rung && AT < output_frame.get() + block_frames.get() as u64
    }
}

/// A source of silence with a latency of `frames`.
fn silent_late(graph: &mut Graph<f32>, number: u64, frames: usize) -> Port<AudioOutput> {
    let mut declaration = declaration_with_latency(frames);
    let output = declaration.audio_output(ChannelMap::MONO);
    graph
        .add(
            key(number),
            PremadeNode::new(declaration, move |io| io.silence_audio_output(output)),
        )
        .unwrap();
    Port::new(key(number), output)
}

/// Renders an [`Alarm`] in blocks of `block` frames and returns what reaches the speaker and how
/// often the alarm was called. Its input arrives `arrival` frames late and the outputs are
/// aligned `alignment` frames late, so its output frame is the block's plus the difference.
fn alarm(block: usize, arrival: usize, alignment: usize, sleeps: bool) -> (Vec<u32>, usize) {
    let GraphParts {
        mut graph,
        mut renderer,
        ..
    } = Graph::<f32>::builder()
        .max_block(max_block(block))
        .build()
        .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let node = Alarm {
        sleeps,
        calls: calls.clone(),
    };
    let declaration = graph.add(key(1), node).unwrap();
    let [input] = declaration.audio_inputs().indices().unwrap();
    let [output] = declaration.audio_outputs().indices().unwrap();
    let sink = graph.add_output(key(10), ChannelMap::MONO).unwrap();
    graph
        .connect(Wire::audio(Port::new(key(1), output), sink))
        .unwrap();
    let before = silent_late(&mut graph, 2, arrival);
    graph
        .connect(Wire::audio(before, Port::new(key(1), input)))
        .unwrap();
    let beside = silent_late(&mut graph, 3, alignment);
    graph.connect(Wire::audio(beside, sink)).unwrap();
    graph.commit().unwrap();
    let mut heard = Vec::new();
    while heard.len() < 2_048 {
        renderer.render(Samples::new(block), |_, _, planes| {
            heard.extend(planes.plane(0).iter().map(|x| x.to_bits()));
        });
    }
    (heard, calls.load(Ordering::Relaxed))
}

/// A node that sleeps until a frame it knows is called in the block that has it, at one frame a
/// block and at 64, wherever latency puts its output frame: it renders the bits of a node called
/// in every block, and is called a few times only.
#[test]
fn a_node_asleep_until_a_frame_is_called_in_the_block_that_has_it() {
    for block in [1, 64] {
        for (arrival, alignment) in [(0, 0), (0, 300), (300, 300), (100, 300)] {
            let at = format!("blocks of {block}, arrival {arrival}, alignment {alignment}");
            let (asleep, calls) = alarm(block, arrival, alignment, true);
            let (awake, every) = alarm(block, arrival, alignment, false);
            assert_eq!(asleep, awake, "{at}");
            assert_eq!(asleep[AT as usize], 0.5f32.to_bits(), "{at}");
            assert_eq!(asleep.iter().filter(|x| **x != 0).count(), 1, "{at}");
            // The first block, the one a debug build checks the report in, and the one with the
            // frame.
            assert!(calls <= 3 && every > 3, "{at}: {calls} calls of {every}");
        }
    }
}
