//! The prototype's figures: a chain's analytic figure, latency compensation, events across
//! blocks, an edit across the swap, a panicking node and the render call's blocks.

use crate::nodes::{
    Counter, EventLatency, EventSource, EventToAudio, FrameStamp, Gain, LatencyDelay, PanicAt,
    tagged,
};
use crate::rig::graph_f64;
use std::collections::BTreeMap;
use tutti_graph::{
    AudioInput, AudioOutput, ChannelMap, Declaration, EventOutput, FixedRate, Graph, Io, Latency,
    Node, NodeKey, Port, PrepareError, Processor, RenderConfig, Renderer, Samples, Timed, Wire,
};

fn key(n: u64) -> NodeKey {
    NodeKey::new(n)
}

fn add(graph: &mut Graph<f64>, n: u64, node: impl Node<f64> + 'static) {
    graph.add(key(n), Box::new(node)).unwrap();
}

fn out_of(graph: &Graph<f64>, n: u64) -> Port<AudioOutput> {
    let [out] = graph
        .topology()
        .declaration(key(n))
        .unwrap()
        .audio_outputs()
        .indices()
        .unwrap();
    Port::new(key(n), out)
}

fn in_of(graph: &Graph<f64>, n: u64) -> Port<AudioInput> {
    let [input] = graph
        .topology()
        .declaration(key(n))
        .unwrap()
        .audio_inputs()
        .indices()
        .unwrap();
    Port::new(key(n), input)
}

/// Wires the audio output of node `from` to the input of node or output `to`.
fn wire(graph: &mut Graph<f64>, from: u64, to: u64) {
    let wire = Wire::audio(out_of(graph, from), in_of(graph, to));
    graph.connect(wire).unwrap();
}

fn add_output(graph: &mut Graph<f64>, n: u64) {
    graph.add_output(key(n), ChannelMap::MONO).unwrap();
}

/// Renders `frames` frames and returns channel 0 of the output `n`.
fn render(renderer: &mut Renderer<f64>, frames: usize, n: u64) -> Vec<f64> {
    let mut heard = Vec::new();
    renderer.render(Samples::new(frames), |_, output, planes| {
        if output == key(n) {
            heard.extend_from_slice(planes.plane(0));
        }
    });
    heard
}

fn render_many(renderer: &mut Renderer<f64>, sizes: &[usize], n: u64) -> Vec<f64> {
    sizes
        .iter()
        .flat_map(|&n_| render(renderer, n_, n))
        .collect()
}

const SIZES: [usize; 9] = [64, 17, 1, 128, 33, 100, 7, 64, 90];

fn bits(samples: &[f64]) -> Vec<u64> {
    samples.iter().map(|x| x.to_bits()).collect()
}

#[test]
fn a_chain_renders_the_analytic_figure() {
    let (mut graph, mut renderer, _log) = graph_f64(0, 128);
    add(&mut graph, 1, Counter(1.0));
    add(&mut graph, 2, Gain(2.0));
    add_output(&mut graph, 3);
    wire(&mut graph, 1, 2);
    wire(&mut graph, 2, 3);
    graph.commit().unwrap();
    let heard = render_many(&mut renderer, &SIZES, 3);
    for (t, x) in heard.iter().enumerate() {
        assert_eq!(*x, 2.0 * (t as f64 + 1.0), "frame {t}");
    }
    assert_eq!(
        graph.metrics().frames_rendered(),
        SIZES.iter().sum::<usize>() as u64
    );
    assert_eq!(graph.latency().get(), Samples::ZERO);
}

/// 1 -> {2 gain 2, 3 latency 100} -> output 4 (sum); 2 -> output 5.
fn diamond(graph: &mut Graph<f64>) {
    add(graph, 1, Counter(1.0));
    add(graph, 2, Gain(2.0));
    add(graph, 3, LatencyDelay(100));
    add_output(graph, 4);
    add_output(graph, 5);
    wire(graph, 1, 2);
    wire(graph, 1, 3);
    wire(graph, 2, 4);
    wire(graph, 3, 4);
    wire(graph, 2, 5);
}

/// The counter's sample at frame `t`, zero before the first frame.
fn x(t: i64) -> f64 {
    if t < 0 { 0.0 } else { t as f64 + 1.0 }
}

#[test]
fn latency_is_compensated_across_a_diamond_with_unequal_paths() {
    let (mut graph, mut renderer, _log) = graph_f64(0, 128);
    diamond(&mut graph);
    graph.commit().unwrap();
    assert_eq!(graph.latency().get(), Samples::new(100));
    let (mut sum, mut short) = (Vec::new(), Vec::new());
    for size in SIZES {
        renderer.render(Samples::new(size), |_, output, planes| {
            if output == key(4) {
                sum.extend_from_slice(planes.plane(0));
            } else if output == key(5) {
                short.extend_from_slice(planes.plane(0));
            }
        });
    }
    for (t, v) in sum.iter().enumerate() {
        assert_eq!(*v, 3.0 * x(t as i64 - 100), "output 4 at frame {t}");
    }
    for (t, v) in short.iter().enumerate() {
        assert_eq!(
            *v,
            2.0 * x(t as i64 - 100),
            "output 5 (delayed to the latest arrival) at frame {t}"
        );
    }
}

#[test]
fn the_output_frame_follows_the_arrival() {
    // 1 FrameStamp -> {2 latency 100, 4 gain 1} -> output 3
    let (mut graph, mut renderer, _log) = graph_f64(0, 128);
    add(&mut graph, 1, FrameStamp);
    add(&mut graph, 2, LatencyDelay(100));
    add(&mut graph, 4, Gain(1.0));
    add_output(&mut graph, 3);
    wire(&mut graph, 1, 2);
    wire(&mut graph, 1, 4);
    wire(&mut graph, 2, 3);
    wire(&mut graph, 4, 3);
    graph.commit().unwrap();
    let heard = render_many(&mut renderer, &SIZES, 3);
    for (t, v) in heard.iter().enumerate() {
        // A source has arrival 0 and writes its frame plus the alignment, so both paths reach the
        // output at time t carrying source time t - 100: 2 * t, and 0 before 100.
        let expect = if t >= 100 { 2.0 * t as f64 } else { 0.0 };
        assert_eq!(*v, expect, "frame {t}");
    }
}

#[test]
fn events_are_compensated_and_carried_across_blocks() {
    // 1 EventSource(5) -> 4 EventToAudio directly; 1 -> 2 EventLatency(64) -> 4
    let (mut graph, mut renderer, _log) = graph_f64(0, 128);
    add(&mut graph, 1, EventSource(5));
    add(&mut graph, 2, EventLatency(64));
    add(&mut graph, 4, EventToAudio);
    add_output(&mut graph, 3);
    let event_out = |graph: &Graph<f64>, n: u64| {
        let [o] = graph
            .topology()
            .declaration(key(n))
            .unwrap()
            .event_outputs()
            .indices()
            .unwrap();
        Port::new(key(n), o)
    };
    let event_in = |graph: &Graph<f64>, n: u64| {
        let [i] = graph
            .topology()
            .declaration(key(n))
            .unwrap()
            .event_inputs()
            .indices()
            .unwrap();
        Port::new(key(n), i)
    };
    for (from, to) in [(1, 2), (1, 4), (2, 4)] {
        let wire = Wire::event(event_out(&graph, from), event_in(&graph, to));
        graph.connect(wire).unwrap();
    }
    wire(&mut graph, 4, 3);
    graph.commit().unwrap();
    let heard = render_many(&mut renderer, &[48; 10], 3);
    for (t, v) in heard.iter().enumerate() {
        let hit = t >= 69 && (t - 69) % 48 == 0;
        assert_eq!(*v, if hit { 2.0 } else { 0.0 }, "frame {t}");
    }
}

#[test]
fn an_edit_keeps_node_state_and_delay_contents_across_the_swap() {
    let (mut graph, mut renderer, _log) = graph_f64(0, 128);
    diamond(&mut graph);
    graph.commit().unwrap();
    let before = render_many(&mut renderer, &[100, 37], 4);
    // An unrelated edit: a new output fed by a new gain from the counter.
    add(&mut graph, 10, Gain(5.0));
    add_output(&mut graph, 11);
    wire(&mut graph, 1, 10);
    wire(&mut graph, 10, 11);
    let ticket = graph.commit().unwrap();
    let after = render_many(&mut renderer, &[64, 64, 5], 4);
    assert!(graph.is_adopted(ticket));
    let all: Vec<f64> = before.into_iter().chain(after).collect();
    for (t, v) in all.iter().enumerate() {
        assert_eq!(*v, 3.0 * x(t as i64 - 100), "frame {t} across the swap");
    }
    // The replaced instance is reclaimed on the control side.
    graph.collect();
}

#[test]
fn a_delay_line_of_a_new_length_keeps_every_frame_and_a_new_node_starts_new() {
    let (mut graph, mut renderer, _log) = graph_f64(0, 128);
    diamond(&mut graph);
    graph.commit().unwrap();
    let t0: usize = 100 + 37;
    let before = render_many(&mut renderer, &[100, 37], 4);
    // Replace node 3 (latency 100) by a new node 3 of latency 140.
    graph.remove(key(3)).unwrap();
    add(&mut graph, 3, LatencyDelay(140));
    wire(&mut graph, 1, 3);
    wire(&mut graph, 3, 4);
    graph.commit().unwrap();
    assert_eq!(graph.latency().get(), Samples::new(140));
    let after = render_many(&mut renderer, &[64, 64, 64, 64], 4);
    let all: Vec<f64> = before.into_iter().chain(after).collect();
    for (t, v) in all.iter().enumerate() {
        let ti = t as i64;
        let expect = if t < t0 {
            3.0 * x(ti - 100)
        } else {
            // Path A (the gain) is delayed to the new alignment of 140 and keeps every frame its line
            // had; path B is a new node that starts at t0.
            let a = 2.0 * x(ti - 140);
            let b = if ti - 140 >= t0 as i64 {
                x(ti - 140)
            } else {
                0.0
            };
            a + b
        };
        assert_eq!(*v, expect, "frame {t} (swap at {t0})");
    }
}

#[test]
fn a_panicking_node_goes_silent_and_the_others_keep_rendering() {
    let (mut graph, mut renderer, _log) = graph_f64(0, 128);
    add(&mut graph, 1, Counter(1.0));
    add(&mut graph, 2, PanicAt(1));
    add(&mut graph, 4, Gain(1.0));
    add_output(&mut graph, 3);
    add_output(&mut graph, 5);
    wire(&mut graph, 1, 2);
    wire(&mut graph, 1, 4);
    wire(&mut graph, 2, 3);
    wire(&mut graph, 4, 5);
    graph.commit().unwrap();
    let (mut panicking, mut healthy) = (Vec::new(), Vec::new());
    for _ in 0..3 {
        renderer.render(Samples::new(10), |_, output, planes| {
            if output == key(3) {
                panicking.extend_from_slice(planes.plane(0));
            } else if output == key(5) {
                healthy.extend_from_slice(planes.plane(0));
            }
        });
    }
    assert_eq!(
        &panicking[..10],
        &(1..=10).map(f64::from).collect::<Vec<_>>()[..]
    );
    assert!(
        panicking[10..].iter().all(|v| *v == 0.0),
        "silent from the block of the panic on"
    );
    assert_eq!(healthy, (1..=30).map(f64::from).collect::<Vec<_>>());
    assert!(graph.node_metrics(key(2)).unwrap().panicked());
    assert!(!graph.node_metrics(key(4)).unwrap().panicked());
}

/// A wide graph: 8 counters, each through a gain and a latency node of its own length, into two
/// sums.
fn wide(graph: &mut Graph<f64>) {
    add_output(graph, 900);
    add_output(graph, 901);
    for i in 0..8u64 {
        let c = 10 * (i + 1);
        add(graph, c, Counter(1.0 + 0.37 * i as f64));
        add(graph, c + 1, Gain(0.5 + 0.11 * i as f64));
        add(graph, c + 2, LatencyDelay(13 * (i as usize + 1)));
        wire(graph, c, c + 1);
        wire(graph, c + 1, c + 2);
        wire(graph, c + 2, if i % 2 == 0 { 900 } else { 901 });
        if i % 3 == 0 {
            wire(graph, c + 1, 901);
        }
    }
}

#[test]
fn single_thread_and_pool_renders_are_bit_identical() {
    let render_with = |workers| {
        let (mut graph, mut renderer, _log) = graph_f64(workers, 128);
        wide(&mut graph);
        graph.commit().unwrap();
        let sizes: Vec<usize> = SIZES.iter().cycle().take(40).copied().collect();
        (
            render_many(&mut renderer, &sizes, 900),
            render_many(&mut renderer, &sizes, 901),
        )
    };
    let one = render_with(0);
    for workers in [1, 3, 7] {
        let many = render_with(workers);
        assert_eq!(bits(&one.0), bits(&many.0), "output 900, {workers} workers");
        assert_eq!(bits(&one.1), bits(&many.1), "output 901, {workers} workers");
    }
    assert!(one.0.iter().any(|v| *v != 0.0));
}

/// A stereo source: channel 0 is the frame number, channel 1 its negative.
struct Pair;
struct PairP(AudioOutput);
impl Node<f64> for Pair {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_output(ChannelMap::STEREO)
            .build()?;
        let [out] = d.audio_outputs().indices().map_err(PrepareError::from)?;
        Ok((d, Box::new(PairP(out))))
    }
}
impl Processor<f64> for PairP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let f = io.output_frame().get() as f64;
        let (_, mut outputs) = io.audio();
        let mut o = outputs.get_mut(self.0);
        for (i, x) in o.plane_mut(0).iter_mut().enumerate() {
            *x = f + i as f64;
        }
        for (i, x) in o.plane_mut(1).iter_mut().enumerate() {
            *x = -(f + i as f64);
        }
    }
}

/// An event on every frame that is a multiple of 20, tagged by the frame number, so the events do
/// not depend on how the frames are cut into blocks.
struct EveryTwentieth;
struct EveryTwentiethP(EventOutput);
impl Node<f64> for EveryTwentieth {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .event_output(FixedRate::new(8).unwrap())
            .build()?;
        let [o] = d.event_outputs().indices().map_err(PrepareError::from)?;
        Ok((d, Box::new(EveryTwentiethP(o))))
    }
}
impl Processor<f64> for EveryTwentiethP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let f = io.output_frame().get();
        let frames = io.block_frames().get();
        let mut out = io.event_output(self.0);
        for i in 0..frames {
            if (f + i as u64).is_multiple_of(20) {
                let _ = out.push(Timed {
                    offset: Samples::new(i),
                    value: tagged(((f + i as u64) % 1000) as u32),
                });
            }
        }
    }
}

const LARGEST: usize = 16;

/// A graph with an audio delay line, an event delay line, and two outputs of different widths: a
/// mono output that sums three paths, and a stereo one.
fn block_rig(largest: usize) -> (Graph<f64>, Renderer<f64>) {
    let (mut graph, renderer, _log) = graph_f64(0, largest);
    let stereo = graph.add_output(key(901), ChannelMap::STEREO).unwrap();
    add_output(&mut graph, 900);
    add(&mut graph, 1, FrameStamp);
    add(&mut graph, 2, LatencyDelay(20));
    add(&mut graph, 4, EveryTwentieth);
    add(&mut graph, 5, EventLatency(7));
    add(&mut graph, 6, EventToAudio);
    add(&mut graph, 7, Pair);
    wire(&mut graph, 1, 2);
    wire(&mut graph, 2, 900);
    wire(&mut graph, 1, 900);
    let events = |graph: &Graph<f64>, from: u64, to: u64| {
        let declaration = |n| graph.topology().declaration(key(n)).unwrap();
        let [o] = declaration(from).event_outputs().indices().unwrap();
        let [i] = declaration(to).event_inputs().indices().unwrap();
        Wire::event(Port::new(key(from), o), Port::new(key(to), i))
    };
    for (from, to) in [(4, 5), (5, 6), (4, 6)] {
        let wire = events(&graph, from, to);
        graph.connect(wire).unwrap();
    }
    wire(&mut graph, 6, 900);
    graph
        .connect(Wire::audio(out_of(&graph, 7), stereo))
        .unwrap();
    graph.commit().unwrap();
    (graph, renderer)
}

/// The bits of every frame of every output, by output and channel, after rendering `total`
/// frames in calls of the lengths `cuts` gives.
fn rendered(
    largest: usize,
    total: usize,
    cuts: impl Iterator<Item = usize>,
) -> BTreeMap<(u64, usize), Vec<u64>> {
    let (_graph, mut renderer) = block_rig(largest);
    let mut bits: BTreeMap<(u64, usize), Vec<u64>> = BTreeMap::new();
    let mut left = total;
    for cut in cuts {
        if left == 0 {
            break;
        }
        let n = cut.min(left);
        let before: BTreeMap<(u64, usize), usize> =
            bits.iter().map(|(k, v)| (*k, v.len())).collect();
        renderer.render(Samples::new(n), |offset, output, planes| {
            for c in 0..planes.channels().count() {
                let v = bits.entry((output.get(), c)).or_default();
                let start = before.get(&(output.get(), c)).copied().unwrap_or(0) + offset.get();
                assert_eq!(
                    v.len(),
                    start,
                    "output {} channel {c} comes block by block",
                    output.get()
                );
                v.extend(planes.plane(c).iter().map(|x| x.to_bits()));
            }
        });
        left -= n;
    }
    assert_eq!(left, 0);
    bits
}

#[test]
fn a_call_of_any_length_renders_as_its_blocks_would() {
    for length in 1..=3 * LARGEST {
        // More than the longest wait, in calls of the length, so that what a call leaves is what
        // the next starts from.
        let total = 2 * length + 40;
        let whole = rendered(LARGEST, total, std::iter::repeat(length));
        assert!(
            whole.values().all(|v| v.len() == total),
            "every output of length {length} has every frame"
        );
        assert!(
            whole
                .get(&(900, 0))
                .unwrap()
                .iter()
                .any(|b| f64::from_bits(*b) != 0.0),
            "the mono output is not silent"
        );
        assert_eq!(
            whole.get(&(901, 1)).map(Vec::len),
            Some(total),
            "the stereo output has two channels"
        );
        assert_eq!(
            whole,
            rendered(LARGEST, total, std::iter::repeat(LARGEST)),
            "calls of the largest block, length {length}"
        );
        assert_eq!(
            whole,
            rendered(LARGEST, total, std::iter::repeat(1)),
            "calls of 1, length {length}"
        );
    }
}

#[test]
fn a_graph_renders_the_same_bits_for_any_largest_block() {
    let total = 300;
    assert_eq!(
        rendered(LARGEST, total, std::iter::repeat(7)),
        rendered(8 * LARGEST, total, std::iter::repeat(7)),
    );
}

#[test]
fn a_call_of_no_frames_renders_nothing() {
    let (graph, mut renderer) = block_rig(LARGEST);
    let mut calls = 0;
    renderer.render(Samples::ZERO, |_, _, _| calls += 1);
    assert_eq!(calls, 0);
    assert_eq!(graph.metrics().frames_rendered(), 0);
}
