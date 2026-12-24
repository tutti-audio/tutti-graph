//! The arithmetic of a sum, and what NaN, infinity and subnormal values do in every operation the renderer has, in
//! the flush-to-zero mode every participant renders in.

use crate::nodes::{Gain, InPlaceGain, LatencyDelay};
use crate::rig::{Bits, Rng, audio_wire, graph_f64, key};
use std::hint::black_box;
use tutti_graph::{
    AudioOutput, ChannelMap, Declaration, Graph, Io, Node, Port, PrepareContext, PrepareError,
    Processor, Renderer, Samples, Wire,
};

const BLOCK: usize = 32;

/// A source that writes `value` on every frame.
struct Fixed(f64);
struct FixedProcessor(f64, AudioOutput);
impl Node<f64> for Fixed {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        Ok((declaration, Box::new(FixedProcessor(self.0, out))))
    }
}
impl Processor<f64> for FixedProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let (_, mut outputs) = io.audio();
        outputs.get_mut(self.1).plane_mut(0).fill(self.0);
    }
}

/// A node with two mono outputs, which write `first` and `second` on every frame.
struct TwoOutputs(f64, f64);
struct TwoOutputsProcessor(f64, f64, AudioOutput, AudioOutput);
impl Node<f64> for TwoOutputs {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let first = declaration.audio_output(ChannelMap::MONO);
        let second = declaration.audio_output(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(TwoOutputsProcessor(self.0, self.1, first, second)),
        ))
    }
}
impl Processor<f64> for TwoOutputsProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let (_, mut outputs) = io.audio();
        outputs.get_mut(self.2).plane_mut(0).fill(self.0);
        outputs.get_mut(self.3).plane_mut(0).fill(self.1);
    }
}

/// A source whose sample `n` (counting the samples it wrote) is `values[n % values.len()]` before `until` and `after` from
/// `until` on.
struct PatternSource {
    values: Vec<f64>,
    until: u64,
    after: f64,
}
struct PatternProcessor {
    pattern: PatternSource,
    n: u64,
    out: AudioOutput,
}
impl PatternSource {
    fn value_at(&self, frame: u64) -> f64 {
        if frame < self.until {
            self.values[(frame % self.values.len() as u64) as usize]
        } else {
            self.after
        }
    }
}
impl Node<f64> for PatternSource {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        let pattern = Self {
            values: self.values.clone(),
            until: self.until,
            after: self.after,
        };
        Ok((
            declaration,
            Box::new(PatternProcessor { pattern, n: 0, out }),
        ))
    }
}
impl Processor<f64> for PatternProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let (_, mut outputs) = io.audio();
        for sample in outputs.get_mut(self.out).plane_mut(0) {
            *sample = self.pattern.value_at(self.n);
            self.n += 1;
        }
    }
}

/// Renders `frames` frames and returns the bits of channel 0 of every output, all the blocks of the call end to end.
fn render_all_bits(renderer: &mut Renderer<f64>, frames: usize) -> Bits {
    let mut outputs = Bits::new();
    renderer.render(Samples::new(frames), |_, output, planes| {
        outputs
            .entry(output.get())
            .or_default()
            .extend(planes.plane(0).iter().map(|x| x.to_bits()));
    });
    outputs
}

fn harness(workers: usize) -> (Graph<f64>, Renderer<f64>, tutti_graph::LogDrain) {
    graph_f64(workers, BLOCK)
}

/// A mono graph output under `n`.
fn add_output(graph: &mut Graph<f64>, n: u64) -> Port<tutti_graph::AudioInput> {
    graph.add_output(key(n), ChannelMap::MONO).unwrap()
}

/// Whether `got` is the bits of `want`, or a NaN where `want` is one: a NaN's payload is not a figure.
fn is_same_bits(want: f64, got: u64) -> bool {
    if want.is_nan() {
        f64::from_bits(got).is_nan()
    } else {
        want.to_bits() == got
    }
}

fn assert_figure(want: impl Fn(u64) -> f64, got: &[u64], context: &str) {
    for (t, &bits) in got.iter().enumerate() {
        let want = want(t as u64);
        assert!(
            is_same_bits(want, bits),
            "{context}: frame {t} wants {want:e} ({:#x}), gives {:e} ({bits:#x})",
            want.to_bits(),
            f64::from_bits(bits)
        );
    }
}

#[test]
fn a_hundred_sources_into_one_port_sum_as_one_left_fold_in_key_order_whatever_the_order_of_the_edits()
 {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    // Values over a wide range of magnitudes, so that the sum of a different order differs in its bits.
    let values: Vec<f64> = (0..100)
        .map(|_| {
            let mantissa = 1.0 + (rng.below(1 << 20) as f64) / f64::from(1u32 << 20);
            let sign = if rng.below(2) == 0 { 1.0 } else { -1.0 };
            sign * mantissa * 2f64.powi(rng.below(60) as i32 - 30)
        })
        .collect();
    let mut folded = values[0];
    for value in &values[1..] {
        folded += value;
    }
    let mut reversed = values[99];
    for value in values[..99].iter().rev() {
        reversed += value;
    }
    assert_ne!(
        folded.to_bits(),
        reversed.to_bits(),
        "the data tells the orders apart"
    );
    for workers in [0, 2] {
        let (mut graph, mut renderer, _log) = harness(workers);
        // The nodes are added and wired in a shuffled order; the key `k + 1` holds `values[k]`.
        let mut order: Vec<usize> = (0..100).collect();
        for i in (1..order.len()).rev() {
            order.swap(i, rng.below(i as u64 + 1) as usize);
        }
        for &k in &order {
            graph.add(key(k as u64 + 1), Fixed(values[k])).unwrap();
        }
        let sink = add_output(&mut graph, 1000);
        for &k in &order {
            let wire = Wire::audio(
                crate::rig::audio_source(
                    key(k as u64 + 1),
                    crate::rig::declaration_of(&graph, k as u64 + 1),
                ),
                sink,
            );
            graph.connect(wire).unwrap();
        }
        graph.commit().unwrap();
        let got = render_all_bits(&mut renderer, BLOCK * 2);
        assert!(
            got[&1000].iter().all(|&bits| bits == folded.to_bits()),
            "{workers} workers: {:?}",
            got[&1000].first().map(|&bits| f64::from_bits(bits))
        );
    }
}

#[test]
fn the_ports_of_one_node_sum_in_the_order_of_their_indices_after_the_node_of_a_lower_key() {
    // One addend of a lower key, then the two ports of one node. Each other order of the three gives another sum.
    let (x, p0, p1) = (1e16f64, 1.0f64, 2.0f64);
    let wanted = (x + p0) + p1;
    assert_ne!(wanted.to_bits(), ((x + p1) + p0).to_bits());
    assert_ne!(wanted.to_bits(), ((p0 + p1) + x).to_bits());
    let (mut graph, mut renderer, _log) = harness(0);
    graph.add(key(1), Fixed(x)).unwrap();
    let two = graph.add(key(2), TwoOutputs(p0, p1)).unwrap();
    let [first, second] = two.audio_outputs().indices().unwrap();
    let sink = add_output(&mut graph, 9);
    // The later port is connected first, and the lower key last.
    graph
        .connect(Wire::audio(Port::new(key(2), second), sink))
        .unwrap();
    graph
        .connect(Wire::audio(Port::new(key(2), first), sink))
        .unwrap();
    let wire = audio_wire(&graph, 1, 9);
    graph.connect(wire).unwrap();
    graph.commit().unwrap();
    let got = render_all_bits(&mut renderer, BLOCK);
    assert!(got[&9].iter().all(|&bits| bits == wanted.to_bits()));
}

#[test]
fn a_sum_of_a_positive_and_a_negative_zero_is_positive_in_either_order() {
    for (a, b) in [(0.0f64, 0.0f64), (0.0, -0.0), (-0.0, 0.0)] {
        let (mut graph, mut renderer, _log) = harness(0);
        graph.add(key(1), Fixed(a)).unwrap();
        graph.add(key(2), Fixed(b)).unwrap();
        add_output(&mut graph, 9);
        for from in [1, 2] {
            let wire = audio_wire(&graph, from, 9);
            graph.connect(wire).unwrap();
        }
        graph.commit().unwrap();
        let got = render_all_bits(&mut renderer, BLOCK);
        assert!(
            got[&9].iter().all(|&bits| bits == 0.0f64.to_bits()),
            "{a:?} + {b:?}"
        );
    }
}

/// The values of the first source, one for each frame of its period: a NaN, both infinities, subnormals of each sign,
/// zero, the largest finite value and two ordinary ones.
fn first_pattern() -> Vec<f64> {
    vec![
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MIN_POSITIVE / 2.0,
        -f64::MIN_POSITIVE / 2.0,
        0.0,
        1.5,
        f64::MAX,
        -3.0,
    ]
}

/// The second source's, of another period, so that every pair of values meets.
fn second_pattern() -> Vec<f64> {
    vec![
        f64::INFINITY,
        5e-324,
        f64::NAN,
        f64::NEG_INFINITY,
        f64::MAX,
        -0.5,
        0.0,
        -f64::MIN_POSITIVE / 2.0,
    ]
}

#[test]
fn nan_infinity_and_subnormal_values_pass_through_every_operation_and_nothing_latches() {
    // Two periods of both patterns meet every pair, then both sources go on with finite values.
    let until = 9 * 8 * 3;
    let (first_after, second_after) = (3.0, 0.25);
    // The latency of the longest path, which every output waits for.
    let delay = 40u64;
    let a = PatternSource {
        values: first_pattern(),
        until,
        after: first_after,
    };
    let b = PatternSource {
        values: second_pattern(),
        until,
        after: second_after,
    };
    for workers in [0, 2] {
        let (mut graph, mut renderer, _log) = harness(workers);
        graph
            .add(
                key(1),
                PatternSource {
                    values: a.values.clone(),
                    until,
                    after: first_after,
                },
            )
            .unwrap();
        graph
            .add(
                key(2),
                PatternSource {
                    values: b.values.clone(),
                    until,
                    after: second_after,
                },
            )
            .unwrap();
        // Both sources sum into an in-place gain, and the first also feeds a plain gain, so the in-place port gets a
        // copy. The second goes through a node of 40 frames of latency; the plain gain's output waits for it on a
        // delay line, and the two sum into the second output. Every output is aligned to the 40 frames.
        graph.add(key(3), InPlaceGain(0.5)).unwrap();
        graph.add(key(4), Gain(2.0)).unwrap();
        graph.add(key(5), LatencyDelay(40)).unwrap();
        add_output(&mut graph, 100);
        add_output(&mut graph, 101);
        for (from, to) in [(1, 3), (2, 3), (1, 4), (2, 5), (3, 100), (4, 101), (5, 101)] {
            let wire = audio_wire(&graph, from, to);
            graph.connect(wire).unwrap();
        }
        graph.commit().unwrap();
        // The patterns end at frame `until + delay` of the output; the rest of the render reads the finite values.
        let frames = (until + delay) as usize + BLOCK * 6;
        let got = render_all_bits(&mut renderer, frames);
        let sample = |t: u64| (t >= delay).then(|| (a.value_at(t - delay), b.value_at(t - delay)));
        // The figures are the arithmetic of the render's mode: a subnormal operand reads as a zero of
        // its sign and a subnormal result is a zero, so the oracle computes with denormals flushed.
        let flushed = |figure: fn(f64, f64) -> f64| {
            move |t: u64| {
                flush_denormals::with_no_denormals(|| {
                    sample(t).map_or(0.0, |(a, b)| figure(black_box(a), black_box(b)))
                })
            }
        };
        assert_figure(
            flushed(|a, b| 0.5 * (a + b)),
            &got[&100],
            &format!("the in-place gain, {workers} workers"),
        );
        assert_figure(
            flushed(|a, b| 2.0 * a + b),
            &got[&101],
            &format!("the delayed sum, {workers} workers"),
        );
        // Frames from `until + delay` on are the finite figures, to the bit.
        let tail = (until + delay) as usize;
        assert!(
            got[&100][tail..]
                .iter()
                .all(|&bits| bits == (0.5 * (first_after + second_after)).to_bits())
        );
        assert!(
            got[&101][tail..]
                .iter()
                .all(|&bits| bits == (2.0 * first_after + second_after).to_bits())
        );
    }
}

#[test]
fn a_nan_addend_gives_nan_wherever_it_stands_in_the_sum_and_leaves_the_other_frames_alone() {
    // The middle source writes a NaN in every third frame; the others write finite values.
    for nan_at in [1u64, 2, 3] {
        let (mut graph, mut renderer, _log) = harness(0);
        for k in 1..=3u64 {
            let values = if k == nan_at {
                vec![f64::NAN, 1.0, 1.0]
            } else {
                vec![k as f64, k as f64, k as f64]
            };
            graph
                .add(
                    key(k),
                    PatternSource {
                        values,
                        until: u64::MAX,
                        after: 0.0,
                    },
                )
                .unwrap();
        }
        add_output(&mut graph, 9);
        for from in 1..=3 {
            let wire = audio_wire(&graph, from, 9);
            graph.connect(wire).unwrap();
        }
        graph.commit().unwrap();
        let got = render_all_bits(&mut renderer, BLOCK * 2);
        for (t, &bits) in got[&9].iter().enumerate() {
            let sum: f64 = (1..=3u64)
                .map(|k| if k == nan_at { 1.0 } else { k as f64 })
                .sum();
            let want = if t % 3 == 0 { f64::NAN } else { sum };
            assert!(is_same_bits(want, bits), "NaN source {nan_at}, frame {t}");
        }
    }
}

#[test]
fn a_sum_of_opposite_infinities_is_nan_and_of_one_infinity_and_a_finite_value_is_that_infinity() {
    for (a, b, want) in [
        (f64::INFINITY, f64::NEG_INFINITY, f64::NAN),
        (f64::NEG_INFINITY, f64::INFINITY, f64::NAN),
        (f64::INFINITY, 1e308, f64::INFINITY),
        (-1e308, f64::NEG_INFINITY, f64::NEG_INFINITY),
        (f64::MAX, f64::MAX, f64::INFINITY),
    ] {
        let (mut graph, mut renderer, _log) = harness(0);
        graph.add(key(1), Fixed(a)).unwrap();
        graph.add(key(2), Fixed(b)).unwrap();
        add_output(&mut graph, 9);
        for from in [1, 2] {
            let wire = audio_wire(&graph, from, 9);
            graph.connect(wire).unwrap();
        }
        graph.commit().unwrap();
        let got = render_all_bits(&mut renderer, BLOCK);
        assert!(
            got[&9].iter().all(|&bits| is_same_bits(want, bits)),
            "{a:e} + {b:e}"
        );
    }
}
