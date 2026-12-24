//! Silence and idling: a marked output reads as zeros, a silent addend sums as `+0.0`, a node idle is skipped only when
//! its inputs are silent, and delays read the right frames across sound and silence.

#[cfg(debug_assertions)]
use crate::nodes::Sloppy;
use crate::nodes::{
    AlwaysSilent, Calls, CountedSource, Gain, Gated, IdleDelayEffect, IdleGain, IdlePole,
    IdleSynth, LatencyDelay, NegativeZero, PatternedEventSource, RAMP,
};
use crate::rig::{
    Bits, Rng, audio_wire, declaration_of, event_wire, graph_f64, key, max_block, render_bits,
};
use std::collections::BTreeMap;
use tutti_graph::{
    AudioOutput, ChannelMap, Declaration, Graph, Io, LogDrain, Node, Port, PrepareContext,
    PrepareError, Processor, RenderConfig, RenderMode, Renderer, Samples, Wire,
};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame};
use tutti_units::Frame;

const ZERO: u64 = 0;
const NEG_ZERO: u64 = 0x8000_0000_0000_0000;

/// A graph over `f64` whose nodes and outputs are named by number.
struct Harness {
    graph: Graph<f64>,
    renderer: Renderer<f64>,
    _log: LogDrain,
}

impl Harness {
    fn new(workers: usize, max_block: usize) -> Self {
        let (graph, renderer, log) = graph_f64(workers, max_block);
        Self {
            graph,
            renderer,
            _log: log,
        }
    }

    fn add(&mut self, number: u64, node: impl tutti_graph::Node<f64> + 'static) {
        self.graph.add(key(number), node).unwrap();
    }

    fn add_output(&mut self, number: u64) {
        self.graph
            .add_output(key(number), ChannelMap::MONO)
            .unwrap();
    }

    fn wire(&mut self, from: u64, to: u64) {
        let wire = audio_wire(&self.graph, from, to);
        self.graph.connect(wire).unwrap();
    }

    fn event_wire(&mut self, from: u64, to: u64) {
        let wire = event_wire(&self.graph, from, to);
        self.graph.connect(wire).unwrap();
    }

    fn commit(&mut self) {
        self.graph.commit().unwrap();
    }

    fn render(&mut self, frames: usize) -> Bits {
        render_bits(&mut self.renderer, frames)
    }

    fn skipped(&self) -> u64 {
        self.graph.metrics().skipped_calls()
    }
}

fn gated(scale: f64, pattern: u64) -> Gated {
    Gated {
        scale,
        pattern,
        calls: Calls::new(),
    }
}

#[test]
fn a_silent_addend_sums_as_positive_zero_in_either_place() {
    // The silent source is the first input of the sum in one graph and the last in the other; the sound input is `-0.0`.
    for (silent_key, sound_key) in [(1, 2), (2, 1)] {
        let mut h = Harness::new(0, 32);
        h.add(silent_key, AlwaysSilent(Calls::new()));
        h.add(sound_key, NegativeZero);
        h.add_output(10);
        h.wire(1, 10);
        h.wire(2, 10);
        h.commit();
        for _ in 0..3 {
            assert_eq!(h.render(32)[&10], vec![ZERO; 32], "silent={silent_key}");
        }
    }
    // Two sound `-0.0` inputs: the fold of `-0.0` and `-0.0` is `-0.0`.
    let mut h = Harness::new(0, 32);
    h.add(1, NegativeZero);
    h.add(2, NegativeZero);
    h.add_output(10);
    h.wire(1, 10);
    h.wire(2, 10);
    h.commit();
    assert_eq!(h.render(32)[&10], vec![NEG_ZERO; 32]);
}

#[test]
fn a_running_negative_zero_summed_with_a_skipped_node_is_positive_zero() {
    let calls = Calls::new();
    let mut h = Harness::new(0, 32);
    h.add(1, NegativeZero);
    h.add(2, NegativeZero);
    h.add(
        3,
        IdlePole {
            a: 0.5,
            b: 0.5,
            reports_idle: true,
            calls: calls.clone(),
        },
    );
    h.add_output(10);
    for from in [1, 2, 3] {
        h.wire(from, 10);
    }
    h.commit();
    for _ in 0..4 {
        assert_eq!(h.render(32)[&10], vec![ZERO; 32]);
    }
    assert!(h.skipped() >= 2, "the idle node is skipped");
}

#[test]
fn the_sum_of_a_sound_and_a_silent_input_is_the_sound_one_bit_for_bit() {
    let mut h = Harness::new(0, 64);
    h.add(1, gated(3.0, u64::MAX));
    h.add(2, AlwaysSilent(Calls::new()));
    h.add_output(10);
    h.wire(1, 10);
    h.wire(2, 10);
    h.commit();
    let mut frame = 0u64;
    for _ in 0..4 {
        let want: Vec<u64> = (0..64)
            .map(|i| (3.0 * ((frame + i) as f64 + 1.0)).to_bits())
            .collect();
        assert_eq!(h.render(64)[&10], want);
        frame += 64;
    }
}

#[test]
fn a_marked_output_is_read_as_zeros_by_every_reader() {
    // The source writes nothing, and in a debug build its memory holds NaN: a reader that read it would show it.
    let mut h = Harness::new(0, 64);
    h.add(1, AlwaysSilent(Calls::new()));
    h.add(2, Gain(2.0));
    h.add(3, LatencyDelay(40));
    h.add(4, gated(1.0, u64::MAX));
    for key in [10, 11, 12, 13] {
        h.add_output(key);
    }
    h.wire(1, 2);
    h.wire(2, 10); // through a node that is called: it reads zeros and writes zeros
    h.wire(1, 3);
    h.wire(3, 11); // through a latency node that is called
    h.wire(1, 12); // straight to an output that waits 40 frames: a delayed wire
    h.wire(1, 13);
    h.wire(4, 13); // a sum with a sound input
    h.commit();
    let mut frame = 0u64;
    for _ in 0..6 {
        let got = h.render(64);
        for key in [10, 11, 12] {
            assert_eq!(got[&key], vec![ZERO; 64], "output {key}");
        }
        // Output 13 is the sound source alone, delayed by the alignment of 40 frames; the source stamps its output frame,
        // which is its own frame plus the alignment.
        let want: Vec<u64> = (0..64)
            .map(|i| {
                let u = (frame + i) as i64 - 40;
                if u < 0 { 0.0f64 } else { u as f64 + 41.0 }.to_bits()
            })
            .collect();
        assert_eq!(got[&13], want);
        frame += 64;
    }
}

#[test]
fn a_node_that_never_reports_rest_is_never_skipped() {
    let source = Calls::new();
    let sometimes = Calls::new();
    let mut h = Harness::new(0, 64);
    h.add(
        1,
        CountedSource {
            scale: 1.0,
            calls: source.clone(),
        },
    );
    // Sound once, silent after.
    h.add(
        2,
        Gated {
            scale: 1.0,
            pattern: 0b1,
            calls: sometimes.clone(),
        },
    );
    h.add_output(10);
    h.wire(1, 10);
    h.wire(2, 10);
    h.commit();
    for _ in 0..12 {
        h.render(64);
    }
    assert_eq!(source.get(), 12);
    assert_eq!(sometimes.get(), 12);
    assert_eq!(h.skipped(), 0);
}

#[test]
fn an_idle_synth_is_called_on_the_block_an_event_arrives_and_renders_it_exactly() {
    let synth = Calls::new();
    let mut h = Harness::new(0, 64);
    // One event at offset 5 of block 3, one at offset 5 of block 8.
    h.add(
        1,
        PatternedEventSource {
            pattern: (1 << 3) | (1 << 8),
            offset: 5,
            calls: Calls::new(),
        },
    );
    h.add(
        2,
        IdleSynth {
            calls: synth.clone(),
            reports_idle: true,
        },
    );
    h.add_output(10);
    h.event_wire(1, 2);
    h.wire(2, 10);
    h.commit();
    let starts = [3 * 64 + 5, 8 * 64 + 5];
    let mut called_after = Vec::new();
    for block in 0..12u64 {
        let want: Vec<u64> = (0..64u64)
            .map(|i| {
                let u = block * 64 + i;
                starts
                    .iter()
                    .find(|&&s| u >= s && u < s + RAMP)
                    .map_or(0.0, |&s| (u - s + 1) as f64)
                    .to_bits()
            })
            .collect();
        assert_eq!(h.render(64)[&10], want, "block {block}");
        called_after.push(synth.get());
    }
    // Block 0: called (not idle yet), idles. Blocks 1-2: skipped. Block 3: the event wakes it, and its ramp runs into
    // block 4. Block 4: called to finish the ramp, idles. Blocks 5-7 skipped. Block 8: woken. Block 9: finishes.
    // Blocks 10-11: skipped. Calls at blocks 0, 3, 4, 8, 9.
    // Blocks 4 and 9 report idle with the ramp's end in the output, so a debug build also calls blocks 5 and 10, to
    // see that they are silent, and counts them as skips.
    let want = if cfg!(debug_assertions) {
        [1, 1, 1, 2, 3, 4, 4, 4, 5, 6, 7, 7]
    } else {
        [1, 1, 1, 2, 3, 3, 3, 3, 4, 5, 5, 5]
    };
    assert_eq!(called_after, want);
    assert_eq!(h.skipped(), 7);
}

/// A source `2 * (frame + 1)` in blocks 0 to 3 and silent after, reaching an output through a delay of 100 frames (the
/// other output has a node of latency 100, which sets the alignment).
fn ring_graph() -> Harness {
    let mut h = Harness::new(0, 64);
    h.add(1, gated(2.0, 0b1111));
    h.add(2, LatencyDelay(100));
    h.add_output(10);
    h.add_output(11);
    h.wire(1, 10); // the delay
    h.wire(1, 2);
    h.wire(2, 11);
    h.commit();
    h
}

#[test]
fn a_commit_that_lengthens_a_delay_keeps_reading_the_older_samples_and_calls_none_of_them_silent() {
    // The source is sound in blocks 0 to 3 and silent from block 4. A commit at block 4 lengthens the delay to 150 frames, so a
    // larger ring takes over and reads the older ring until its own frames suffice.
    let mut h = ring_graph();
    for _ in 0..4 {
        h.render(64);
    }
    h.add(3, LatencyDelay(150));
    h.add_output(12);
    h.wire(1, 3);
    h.wire(3, 12);
    h.commit();
    assert_eq!(h.graph.output_latency().get(), Samples::new(150));
    for block in 4..14u64 {
        let got = h.render(64);
        for (i, bits) in got[&10].iter().enumerate() {
            let t = block * 64 + i as u64;
            // The delay reads the source's frame `t - 150`; the source sounded in frames 0..256, stamping its frame plus 100
            // (the alignment then).
            let want = match t.checked_sub(150) {
                Some(s) if s < 256 => 2.0 * ((s + 100) as f64 + 1.0),
                _ => 0.0,
            };
            assert_eq!(*bits, want.to_bits(), "t = {t}");
        }
    }
}

#[cfg(debug_assertions)]
#[test]
fn a_node_that_skips_frames_shows_the_nan_pattern_and_one_that_writes_them_all_does_not() {
    // The renderer fills each audio output with NaN before a node runs in a debug build only, so this test checks a debug
    // build only.
    let render_one = |node: Box<dyn Node<f64>>| {
        let mut h = Harness::new(0, 128);
        h.add(1, BoxedNode(node));
        h.add_output(2);
        h.wire(1, 2);
        h.commit();
        let mut seen = Vec::new();
        h.renderer.render(Samples::new(8), |_, _, planes| {
            seen.extend_from_slice(planes.plane(0))
        });
        seen
    };
    let sloppy = render_one(Box::new(Sloppy));
    assert_eq!(&sloppy[..4], &[1.0; 4]);
    assert!(sloppy[4..].iter().all(|x| x.is_nan()), "{sloppy:?}");
    let good = render_one(Box::new(crate::nodes::Counter(1.0)));
    assert_eq!(good, [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]);
}

#[cfg(debug_assertions)]
struct BoxedNode(Box<dyn Node<f64>>);

#[cfg(debug_assertions)]
impl Node<f64> for BoxedNode {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<
        (
            tutti_graph::Declaration,
            Box<dyn tutti_graph::Processor<f64>>,
        ),
        tutti_graph::PrepareError,
    > {
        self.0.prepare(cx)
    }
}

mod payoff {
    use super::*;

    const CHAINS: u64 = 64;

    /// 64 chains `synth(100 + i) -> effect(200 + i) -> output 10`. One event source (key 1) wires to the first `active`
    /// synths. With `reports_idle` false no synth or effect tells the graph it idles.
    fn payoff_graph(
        active: u64,
        workers: usize,
        reports_idle: bool,
    ) -> (Harness, Calls, Calls, Calls) {
        let (events, synths, effects) = (Calls::new(), Calls::new(), Calls::new());
        let mut h = Harness::new(workers, 64);
        h.add(
            1,
            PatternedEventSource {
                pattern: u64::MAX,
                offset: 0,
                calls: events.clone(),
            },
        );
        h.add_output(10);
        for i in 0..CHAINS {
            h.add(
                100 + i,
                IdleSynth {
                    calls: synths.clone(),
                    reports_idle,
                },
            );
            h.add(
                200 + i,
                IdleGain {
                    gain: 0.5,
                    work: 0,
                    calls: effects.clone(),
                    early_out: false,
                    reports_idle,
                },
            );
            h.wire(100 + i, 200 + i);
            h.wire(200 + i, 10);
            if i < active {
                h.event_wire(1, 100 + i);
            }
        }
        h.commit();
        (h, events, synths, effects)
    }

    #[test]
    fn with_56_of_64_sources_silent_the_calls_per_block_are_what_the_rules_predict_and_the_bits_are_the_same_called_or_skipped()
     {
        let blocks = 10u64;
        let (mut h, events, synths, effects) = payoff_graph(8, 0, true);
        // Every active synth ramps 1..=64 from the event at offset 0 of each block; the effect halves; the output sums 8.
        let want: Vec<u64> = (0..64u64)
            .map(|i| (8.0 * 0.5 * (i as f64 + 1.0)).to_bits())
            .collect();
        for block in 0..blocks {
            assert_eq!(h.render(64)[&10], want, "block {block}");
        }
        // Block 0: nothing has reported idle, so every node is called. Every later block: the event source, the 8 synths
        // with an event and the 8 effects after them; the 56 synths have no event and rest, and the 56 effects after them
        // have a silent input and rest.
        assert_eq!(events.get(), blocks);
        assert_eq!(synths.get(), 64 + (blocks - 1) * 8);
        assert_eq!(effects.get(), 64 + (blocks - 1) * 8);
        assert_eq!(h.skipped(), (blocks - 1) * (56 + 56));

        // The same graph with nodes that never report idle is called in every block, skips nothing and renders the same bits.
        let (mut called, events, synths, effects) = payoff_graph(8, 0, false);
        for block in 0..blocks {
            assert_eq!(called.render(64)[&10], want, "called, block {block}");
        }
        assert_eq!(events.get(), blocks);
        assert_eq!(synths.get(), 64 * blocks);
        assert_eq!(effects.get(), 64 * blocks);
        assert_eq!(called.skipped(), 0);
    }

    #[test]
    fn the_payoff_graph_renders_the_same_bits_at_any_worker_count() {
        let mut reference: Option<Vec<Bits>> = None;
        for workers in [0usize, 1, 3, 7] {
            let (mut h, ..) = payoff_graph(8, workers, true);
            let got: Vec<Bits> = (0..6).map(|_| h.render(64)).collect();
            match &reference {
                None => reference = Some(got),
                Some(reference) => assert_eq!(reference, &got, "{workers} workers"),
            }
        }
    }
}

mod random {
    use super::*;

    #[derive(Clone, Debug)]
    enum Kind {
        /// A source that is never silent.
        Counter(f64),
        /// A source silent in the blocks its pattern clears.
        Gated(f64, u64),
        /// A synth fed by its own event source, which fires in the blocks its pattern sets.
        Synth(u64),
        Gain(f64),
        Latency(usize),
        IdleGain(f64),
        IdlePole(f64),
        IdleDelay(usize),
    }

    struct Spec {
        kinds: BTreeMap<u64, Kind>,
        sources: BTreeMap<u64, Vec<u64>>,
        outputs: Vec<u64>,
    }

    /// A pattern with a share of zeros, so that silence comes in stretches of blocks.
    fn random_pattern(rng: &mut Rng) -> u64 {
        let mut bits = 0u64;
        let mut on = rng.below(2) == 0;
        for i in 0..64 {
            if rng.below(6) == 0 {
                on = !on;
            }
            if on {
                bits |= 1 << i;
            }
        }
        bits
    }

    fn random_spec(seed: u64) -> Spec {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let n = 4 + rng.below(28);
        let mut kinds = BTreeMap::new();
        let mut sources = BTreeMap::new();
        for node in 1..=n {
            if node <= 2 || rng.below(4) == 0 {
                let kind = match rng.below(4) {
                    0 => Kind::Counter([1.0, 2.0][rng.below(2) as usize]),
                    1 | 2 => Kind::Gated(
                        [1.0, 2.0, 4.0][rng.below(3) as usize],
                        random_pattern(&mut rng),
                    ),
                    _ => Kind::Synth(random_pattern(&mut rng)),
                };
                kinds.insert(node, kind);
                sources.insert(node, vec![]);
            } else {
                let kind = match rng.below(6) {
                    0 => Kind::Gain([1.0, 2.0, 0.5, -1.5][rng.below(4) as usize]),
                    1 => Kind::Latency(1 + rng.below(150) as usize),
                    2 | 3 => Kind::IdleGain([1.0, -2.0, 0.25][rng.below(3) as usize]),
                    4 => Kind::IdlePole([0.25, 0.5, 0.0625][rng.below(3) as usize]),
                    _ => Kind::IdleDelay(1 + rng.below(150) as usize),
                };
                kinds.insert(node, kind);
                let count = 1 + rng.below(3);
                let mut s: Vec<u64> = (0..count).map(|_| 1 + rng.below(node - 1)).collect();
                s.sort();
                s.dedup();
                sources.insert(node, s);
            }
        }
        let mut outputs = Vec::new();
        for o in 0..1 + rng.below(3) {
            let node = 1000 + o;
            let count = 1 + rng.below(4);
            let mut s: Vec<u64> = (0..count).map(|_| 1 + rng.below(n)).collect();
            s.sort();
            s.dedup();
            sources.insert(node, s);
            outputs.push(node);
        }
        Spec {
            kinds,
            sources,
            outputs,
        }
    }

    /// The graph of `spec`. With `reports_idle` false no node tells the graph it idles, so none is skipped.
    fn harness_for(spec: &Spec, workers: usize, reports_idle: bool) -> Harness {
        let mut h = Harness::new(workers, 128);
        for (node, kind) in &spec.kinds {
            let node = *node;
            match kind {
                Kind::Counter(s) => h.add(
                    node,
                    CountedSource {
                        scale: *s,
                        calls: Calls::new(),
                    },
                ),
                Kind::Gated(s, p) => h.add(node, gated(*s, *p)),
                Kind::Synth(p) => {
                    h.add(
                        node,
                        IdleSynth {
                            calls: Calls::new(),
                            reports_idle,
                        },
                    );
                    h.add(
                        node + 5000,
                        PatternedEventSource {
                            pattern: *p,
                            offset: 3,
                            calls: Calls::new(),
                        },
                    );
                    h.event_wire(node + 5000, node);
                }
                Kind::Gain(g) => h.add(node, Gain(*g)),
                Kind::Latency(l) => h.add(node, LatencyDelay(*l)),
                Kind::IdleGain(g) => h.add(
                    node,
                    IdleGain {
                        gain: *g,
                        work: 0,
                        calls: Calls::new(),
                        early_out: true,
                        reports_idle,
                    },
                ),
                Kind::IdlePole(a) => h.add(
                    node,
                    IdlePole {
                        a: *a,
                        b: 0.5,
                        calls: Calls::new(),
                        reports_idle,
                    },
                ),
                Kind::IdleDelay(l) => h.add(
                    node,
                    IdleDelayEffect {
                        len: *l,
                        calls: Calls::new(),
                        reports_idle,
                    },
                ),
            }
        }
        for o in &spec.outputs {
            h.add_output(*o);
        }
        for (to, sources) in &spec.sources {
            for from in sources {
                h.wire(*from, *to);
            }
        }
        h.commit();
        h
    }

    fn block_sizes(seed: u64) -> Vec<usize> {
        let mut rng = Rng(seed + 77);
        let mut sizes = Vec::new();
        let mut total = 0;
        while total < 2400 {
            let n = [1usize, 2, 17, 64, 128, 100, 64, 64][rng.below(8) as usize];
            sizes.push(n);
            total += n;
        }
        sizes
    }

    #[test]
    fn random_graphs_with_silent_sources_render_the_same_bits_at_any_worker_count_and_whether_or_not_nodes_report_idle()
     {
        let mut skipped_total = 0u64;
        for seed in 1..=60u64 {
            let spec = random_spec(seed);
            let sizes = block_sizes(seed);
            let mut reference: Option<(Vec<Bits>, u64)> = None;
            for workers in [0usize, 1, 3, 7] {
                let mut h = harness_for(&spec, workers, true);
                let got: Vec<Bits> = sizes.iter().map(|&n| h.render(n)).collect();
                let skipped = h.skipped();
                match &reference {
                    None => {
                        skipped_total += skipped;
                        reference = Some((got, skipped));
                    }
                    Some((bits, count)) => {
                        for (block, (a, b)) in bits.iter().zip(&got).enumerate() {
                            assert_eq!(a, b, "seed {seed}, {workers} workers, block {block}");
                        }
                        assert_eq!(*count, skipped, "seed {seed}, {workers} workers: skips");
                    }
                }
            }
            // Idling is invisible: the nodes that never report it are called in every block, skip nothing and render the
            // same bits as the nodes that do.
            let mut called = harness_for(&spec, 0, false);
            let got: Vec<Bits> = sizes.iter().map(|&n| called.render(n)).collect();
            assert_eq!(called.skipped(), 0, "seed {seed}: nothing is skipped");
            let (bits, _) = reference.unwrap();
            for (block, (a, b)) in bits.iter().zip(&got).enumerate() {
                assert_eq!(a, b, "seed {seed}, called, block {block}");
            }
        }
        // The generator reaches the rule: calls were skipped.
        assert!(skipped_total > 0);
    }
}

/// A source that writes a gate, `0.0` before frame 5 and `1.0` from it on, and a pitch of `-0.75`,
/// and never reports idle.
struct GateAndPitch;

struct GateAndPitchProcessor {
    gate: AudioOutput,
    pitch: AudioOutput,
}

impl Node<f64> for GateAndPitch {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let gate = declaration.audio_output(ChannelMap::MONO);
        let pitch = declaration.audio_output(ChannelMap::MONO);
        Ok((declaration, Box::new(GateAndPitchProcessor { gate, pitch })))
    }
}

impl Processor<f64> for GateAndPitchProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let first = io.output_frame().get();
        for (i, sample) in io
            .audio_output(self.gate)
            .plane_mut(0)
            .iter_mut()
            .enumerate()
        {
            *sample = if first + (i as u64) < 5 { 0.0 } else { 1.0 };
        }
        io.audio_output(self.pitch).plane_mut(0).fill(-0.75);
    }
}

#[test]
fn a_node_keeping_a_non_zero_output_and_never_idle_renders_as_one_called_every_block() {
    const FRAMES: usize = 64;
    const BLOCKS: usize = 100;
    let (mut graph, mut renderer, _log) = graph_f64(0, FRAMES);
    graph.add(key(1), GateAndPitch).unwrap();
    let ports: [AudioOutput; 2] = declaration_of(&graph, 1).audio_outputs().indices().unwrap();
    for (output, port) in [10, 11].into_iter().zip(ports) {
        let sink = graph.add_output(key(output), ChannelMap::MONO).unwrap();
        graph
            .connect(Wire::audio(Port::new(key(1), port), sink))
            .unwrap();
    }
    graph.commit().unwrap();

    let config = RenderConfig::new(
        RenderConfig::DEFAULT_SAMPLE_RATE,
        max_block(FRAMES),
        RenderMode::Realtime,
    );
    let mut reference = NodeRig::prepare(&mut GateAndPitch, config).unwrap();

    let mut rendered = [[0u64; FRAMES]; 2];
    for block in 0..BLOCKS {
        assert_no_alloc::assert_no_alloc(|| {
            renderer.render(Samples::new(FRAMES), |_, output, planes| {
                let channel = usize::from(output == key(11));
                for (to, from) in rendered[channel].iter_mut().zip(planes.plane(0)) {
                    *to = from.to_bits();
                }
            });
        });
        let start = (block * FRAMES) as u64;
        let at = OutputFrame::new(Frame::new(start), Alignment::ZERO, Arrival::ZERO);
        reference.run(Samples::new(FRAMES), at).unwrap();
        for (channel, port) in ports.into_iter().enumerate() {
            let want = reference.audio_output(port);
            let want: Vec<u64> = want.plane(0).iter().map(|x| x.to_bits()).collect();
            assert_eq!(rendered[channel].as_slice(), want, "block {block}");
        }
        let gate = |i: usize| if start + (i as u64) < 5 { 0.0f64 } else { 1.0 };
        for i in 0..FRAMES {
            assert_eq!(rendered[0][i], gate(i).to_bits(), "block {block}");
            assert_eq!(rendered[1][i], (-0.75f64).to_bits(), "block {block}");
        }
    }
}
