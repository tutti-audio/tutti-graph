//! Silence and rest: a marked output reads as zeros, a silent addend adds nothing, a node at rest is skipped only when
//! its inputs are silent, and delay taps read the right frames across sound and silence.

use crate::nodes::{
    AlwaysSilent, Calls, CountedSource, EventAt, Gain, Gated, LatencyDelay, NegativeZero, RAMP,
    RestDelayFx, RestGain, RestPole, RestSynth, Sloppy,
};
use std::collections::BTreeMap;
use tutti_graph::{
    AudioInput, AudioOutput, ChannelMap, Graph, MaxBlock, Node, NodeKey, Port, RenderConfig,
    Renderer, SampleRate, Samples, Wire,
};
use tutti_graph::{EventInput, EventOutput, LogDrain};

const ZERO: u64 = 0;
const NEG_ZERO: u64 = 0x8000_0000_0000_0000;

fn k(n: u64) -> NodeKey {
    NodeKey::new(n)
}

/// The bits of every graph output after one block.
type Rendered = BTreeMap<u64, Vec<u64>>;

/// A graph over `f64` that remembers the ports of the nodes it adds.
struct Harness {
    graph: Graph<f64>,
    renderer: Renderer<f64>,
    _log: LogDrain,
    audio_out: BTreeMap<u64, Port<AudioOutput>>,
    audio_in: BTreeMap<u64, Port<AudioInput>>,
    event_out: BTreeMap<u64, Port<EventOutput>>,
    event_in: BTreeMap<u64, Port<EventInput>>,
}

impl Harness {
    fn new(workers: usize, max_block: usize) -> Self {
        let config = RenderConfig::new(
            SampleRate::HZ_48000,
            MaxBlock::new(Samples::new(max_block)).unwrap(),
        );
        let (graph, renderer, log) = Graph::<f64>::builder()
            .workers(workers)
            .build(config)
            .unwrap();
        Self {
            graph,
            renderer,
            _log: log,
            audio_out: BTreeMap::new(),
            audio_in: BTreeMap::new(),
            event_out: BTreeMap::new(),
            event_in: BTreeMap::new(),
        }
    }

    fn add(&mut self, key: u64, node: impl Node<f64> + 'static) {
        let declaration = self
            .graph
            .add(k(key), Box::new(node))
            .map_err(|error| error.to_string())
            .unwrap();
        if let Ok([port]) = declaration.audio_outputs().indices() {
            self.audio_out.insert(key, Port::new(k(key), port));
        }
        if let Ok([port]) = declaration.audio_inputs().indices() {
            self.audio_in.insert(key, Port::new(k(key), port));
        }
        if let Ok([port]) = declaration.event_outputs().indices() {
            self.event_out.insert(key, Port::new(k(key), port));
        }
        if let Ok([port]) = declaration.event_inputs().indices() {
            self.event_in.insert(key, Port::new(k(key), port));
        }
    }

    fn output(&mut self, key: u64) {
        let port = self.graph.add_output(k(key), ChannelMap::MONO).unwrap();
        self.audio_in.insert(key, port);
    }

    fn wire(&mut self, from: u64, to: u64) {
        let wire = Wire::audio(self.audio_out[&from], self.audio_in[&to]);
        self.graph.connect(wire).unwrap();
    }

    fn event_wire(&mut self, from: u64, to: u64) {
        let wire = Wire::event(self.event_out[&from], self.event_in[&to]);
        self.graph.connect(wire).unwrap();
    }

    fn commit(&mut self) {
        self.graph.commit().unwrap();
    }

    fn render(&mut self, frames: usize) -> Rendered {
        let mut outputs = BTreeMap::new();
        self.renderer
            .render(Samples::new(frames), |_, key, planes| {
                outputs.insert(
                    key.get(),
                    planes.plane(0).iter().map(|x| x.to_bits()).collect(),
                );
            });
        outputs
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
fn the_sum_folds_only_its_sound_inputs_so_negative_zero_survives_a_silent_addend_in_either_place() {
    // The silent source is the first input of the sum in one graph and the last in the other; the sound input is `-0.0`.
    for (silent_key, sound_key) in [(1, 2), (2, 1)] {
        let mut h = Harness::new(0, 32);
        h.add(silent_key, AlwaysSilent(Calls::new()));
        h.add(sound_key, NegativeZero);
        h.output(10);
        h.wire(1, 10);
        h.wire(2, 10);
        h.commit();
        for _ in 0..3 {
            assert_eq!(h.render(32)[&10], vec![NEG_ZERO; 32], "silent={silent_key}");
        }
    }
    // Two sound `-0.0` inputs: the fold of `-0.0` and `-0.0` is `-0.0`.
    let mut h = Harness::new(0, 32);
    h.add(1, NegativeZero);
    h.add(2, NegativeZero);
    h.output(10);
    h.wire(1, 10);
    h.wire(2, 10);
    h.commit();
    assert_eq!(h.render(32)[&10], vec![NEG_ZERO; 32]);
}

#[test]
fn a_sum_of_only_silent_inputs_reads_as_positive_zero() {
    let mut h = Harness::new(0, 32);
    h.add(1, AlwaysSilent(Calls::new()));
    h.add(2, AlwaysSilent(Calls::new()));
    h.output(10);
    h.wire(1, 10);
    h.wire(2, 10);
    h.commit();
    assert_eq!(h.render(32)[&10], vec![ZERO; 32]);
}

#[test]
fn the_sum_of_a_sound_and_a_silent_input_is_the_sound_one_bit_for_bit() {
    let mut h = Harness::new(0, 64);
    h.add(1, gated(3.0, u64::MAX));
    h.add(2, AlwaysSilent(Calls::new()));
    h.output(10);
    h.wire(1, 10);
    h.wire(2, 10);
    h.commit();
    let mut at = 0u64;
    for _ in 0..4 {
        let want: Vec<u64> = (0..64)
            .map(|i| (3.0 * ((at + i) as f64 + 1.0)).to_bits())
            .collect();
        assert_eq!(h.render(64)[&10], want);
        at += 64;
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
        h.output(key);
    }
    h.wire(1, 2);
    h.wire(2, 10); // through a node that is called: it reads zeros and writes zeros
    h.wire(1, 3);
    h.wire(3, 11); // through a latency node that is called
    h.wire(1, 12); // straight to an output that waits 40 frames: a delay tap
    h.wire(1, 13);
    h.wire(4, 13); // a sum with a sound input
    h.commit();
    let mut at = 0u64;
    for _ in 0..6 {
        let got = h.render(64);
        for key in [10, 11, 12] {
            assert_eq!(got[&key], vec![ZERO; 64], "output {key}");
        }
        // Output 13 is the sound source alone, delayed by the alignment of 40 frames; the source stamps its output frame,
        // which is its own frame plus the alignment.
        let want: Vec<u64> = (0..64)
            .map(|i| {
                let u = (at + i) as i64 - 40;
                if u < 0 { 0.0f64 } else { u as f64 + 41.0 }.to_bits()
            })
            .collect();
        assert_eq!(got[&13], want);
        at += 64;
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
    h.output(10);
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
fn an_at_rest_synth_is_called_on_the_block_an_event_arrives_and_renders_it_exactly() {
    let synth = Calls::new();
    let mut h = Harness::new(0, 64);
    // One event at offset 5 of block 3, one at offset 5 of block 8.
    h.add(
        1,
        EventAt {
            pattern: (1 << 3) | (1 << 8),
            offset: 5,
            calls: Calls::new(),
        },
    );
    h.add(2, RestSynth(synth.clone()));
    h.output(10);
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
    // Block 0: called (not at rest yet), rests. Blocks 1-2: skipped. Block 3: the event wakes it, and its ramp runs into
    // block 4. Block 4: called to finish the ramp, rests. Blocks 5-7 skipped. Block 8: woken. Block 9: finishes.
    // Blocks 10-11: skipped. Calls at blocks 0, 3, 4, 8, 9.
    assert_eq!(called_after, [1, 1, 1, 2, 3, 3, 3, 3, 4, 5, 5, 5]);
    assert_eq!(h.skipped(), 7);
}

/// The delay-line figure: a source `scale * (frame + 1)` in the blocks of `pattern`, reaching an output through a tap of 100
/// frames (the other output has a node of latency 100, which sets the alignment).
fn ring_graph(pattern: u64) -> Harness {
    let mut h = Harness::new(0, 64);
    h.add(1, gated(2.0, pattern));
    h.add(2, LatencyDelay(100));
    h.output(10);
    h.output(11);
    h.wire(1, 10); // the tap
    h.wire(1, 2);
    h.wire(2, 11);
    h.commit();
    h
}

fn ring_expect(pattern: u64, block: u64, tap: u64) -> Vec<u64> {
    (0..64u64)
        .map(|i| {
            let t = block * 64 + i;
            if t < tap {
                return 0.0f64.to_bits();
            }
            let u = t - tap;
            let on = (pattern >> ((u / 64) % 64)) & 1 == 1;
            // The source stamps its output frame: its own frame plus the alignment, which is the tap's length.
            if on {
                2.0 * ((u + tap) as f64 + 1.0)
            } else {
                0.0
            }
            .to_bits()
        })
        .collect()
}

#[test]
fn a_delay_tap_reads_the_right_samples_across_sound_and_silence() {
    // Sound in blocks 0, 1, 8 and 9.
    let pattern = (1u64 << 0) | (1 << 1) | (1 << 8) | (1 << 9);
    let mut h = ring_graph(pattern);
    for block in 0..16u64 {
        let got = h.render(64);
        let want = ring_expect(pattern, block, 100);
        assert_eq!(got[&10], want, "tap, block {block}");
        assert_eq!(got[&11], want, "node, block {block}");
    }
}

#[test]
fn a_long_gap_then_sound_reads_exact_and_a_gap_window_beside_a_later_sound_block_is_read_in_full() {
    // Sound in blocks 0 and 12: the tap of block 12 reads frames 668..732, which are in the gap but before the sound being
    // fed, and they are zeros whatever the ring says about them.
    let pattern = (1u64 << 0) | (1 << 12);
    let mut h = ring_graph(pattern);
    for block in 0..20u64 {
        assert_eq!(
            h.render(64)[&10],
            ring_expect(pattern, block, 100),
            "block {block}"
        );
    }
}

#[test]
fn a_commit_that_lengthens_a_tap_keeps_reading_the_older_samples_and_calls_none_of_them_silent() {
    // The source is sound in blocks 0 to 3 and silent from block 4. A commit at block 4 lengthens the tap to 150 frames, so a
    // larger ring takes over and reads the older ring until its own frames suffice.
    let mut h = ring_graph(0b1111);
    for _ in 0..4 {
        h.render(64);
    }
    h.add(3, LatencyDelay(150));
    h.output(12);
    h.wire(1, 3);
    h.wire(3, 12);
    h.commit();
    assert_eq!(h.graph.latency().get(), Samples::new(150));
    for block in 4..14u64 {
        let got = h.render(64);
        for (i, bits) in got[&10].iter().enumerate() {
            let t = block * 64 + i as u64;
            // The tap reads the source's frame `t - 150`; the source sounded in frames 0..256, stamping its frame plus 100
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
    // The renderer fills each audio output with NaN before a node runs in a debug build (`run.rs`), so this runs in debug
    // builds only.
    let render_one = |node: Box<dyn Node<f64>>| {
        let mut h = Harness::new(0, 128);
        h.add(1, BoxedNode(node));
        h.output(2);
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
        config: &RenderConfig,
    ) -> Result<
        (
            tutti_graph::Declaration,
            Box<dyn tutti_graph::Processor<f64>>,
        ),
        tutti_graph::PrepareError,
    > {
        self.0.prepare(config)
    }
}

mod payoff {
    use super::*;

    const CHAINS: u64 = 64;

    /// 64 chains `synth(100 + i) -> effect(200 + i) -> output 10`. One event source (key 1) wires to the first `active`
    /// synths.
    fn payoff_graph(active: u64, workers: usize) -> (Harness, Calls, Calls, Calls) {
        let (events, synths, effects) = (Calls::new(), Calls::new(), Calls::new());
        let mut h = Harness::new(workers, 64);
        h.add(
            1,
            EventAt {
                pattern: u64::MAX,
                offset: 0,
                calls: events.clone(),
            },
        );
        h.output(10);
        for i in 0..CHAINS {
            h.add(100 + i, RestSynth(synths.clone()));
            h.add(
                200 + i,
                RestGain {
                    g: 0.5,
                    work: 0,
                    calls: effects.clone(),
                    early_out: false,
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
    fn with_56_of_64_sources_silent_the_calls_per_block_are_what_the_rules_predict() {
        let blocks = 10u64;
        let (mut h, events, synths, effects) = payoff_graph(8, 0);
        // Every active synth ramps 1..=64 from the event at offset 0 of each block; the effect halves; the output sums 8.
        let want: Vec<u64> = (0..64u64)
            .map(|i| (8.0 * 0.5 * (i as f64 + 1.0)).to_bits())
            .collect();
        for block in 0..blocks {
            assert_eq!(h.render(64)[&10], want, "block {block}");
        }
        // Block 0: nothing has reported rest, so every node is called. Every later block: the event source, the 8 synths
        // with an event and the 8 effects after them; the 56 synths have no event and rest, and the 56 effects after them
        // have a silent input and rest.
        assert_eq!(events.get(), blocks);
        assert_eq!(synths.get(), 64 + (blocks - 1) * 8);
        assert_eq!(effects.get(), 64 + (blocks - 1) * 8);
        assert_eq!(h.skipped(), (blocks - 1) * (56 + 56));
    }

    #[test]
    fn the_payoff_graph_renders_the_same_bits_at_any_worker_count() {
        let mut reference: Option<Vec<Rendered>> = None;
        for workers in [0usize, 1, 3, 7] {
            let (mut h, ..) = payoff_graph(8, workers);
            let got: Vec<Rendered> = (0..6).map(|_| h.render(64)).collect();
            match &reference {
                None => reference = Some(got),
                Some(reference) => assert_eq!(reference, &got, "{workers} workers"),
            }
        }
    }
}

mod random {
    use super::*;

    /// A xorshift generator with a fixed seed.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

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
        RestGain(f64),
        RestPole(f64),
        RestDelay(usize),
    }

    struct Spec {
        kinds: BTreeMap<u64, Kind>,
        sources: BTreeMap<u64, Vec<u64>>,
        outputs: Vec<u64>,
    }

    /// A pattern with a share of zeros, so that silence comes in stretches of blocks.
    fn pattern(rng: &mut Rng) -> u64 {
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
        for key in 1..=n {
            if key <= 2 || rng.below(4) == 0 {
                let kind = match rng.below(4) {
                    0 => Kind::Counter([1.0, 2.0][rng.below(2) as usize]),
                    1 | 2 => Kind::Gated([1.0, 2.0, 4.0][rng.below(3) as usize], pattern(&mut rng)),
                    _ => Kind::Synth(pattern(&mut rng)),
                };
                kinds.insert(key, kind);
                sources.insert(key, vec![]);
            } else {
                let kind = match rng.below(6) {
                    0 => Kind::Gain([1.0, 2.0, 0.5, -1.5][rng.below(4) as usize]),
                    1 => Kind::Latency(1 + rng.below(150) as usize),
                    2 | 3 => Kind::RestGain([1.0, -2.0, 0.25][rng.below(3) as usize]),
                    4 => Kind::RestPole([0.25, 0.5, 0.0625][rng.below(3) as usize]),
                    _ => Kind::RestDelay(1 + rng.below(150) as usize),
                };
                kinds.insert(key, kind);
                let count = 1 + rng.below(3);
                let mut s: Vec<u64> = (0..count).map(|_| 1 + rng.below(key - 1)).collect();
                s.sort();
                s.dedup();
                sources.insert(key, s);
            }
        }
        let mut outputs = Vec::new();
        for o in 0..1 + rng.below(3) {
            let key = 1000 + o;
            let count = 1 + rng.below(4);
            let mut s: Vec<u64> = (0..count).map(|_| 1 + rng.below(n)).collect();
            s.sort();
            s.dedup();
            sources.insert(key, s);
            outputs.push(key);
        }
        Spec {
            kinds,
            sources,
            outputs,
        }
    }

    fn build(spec: &Spec, workers: usize) -> Harness {
        let mut h = Harness::new(workers, 128);
        for (key, kind) in &spec.kinds {
            let key = *key;
            match kind {
                Kind::Counter(s) => h.add(
                    key,
                    CountedSource {
                        scale: *s,
                        calls: Calls::new(),
                    },
                ),
                Kind::Gated(s, p) => h.add(key, gated(*s, *p)),
                Kind::Synth(p) => {
                    h.add(key, RestSynth(Calls::new()));
                    h.add(
                        key + 5000,
                        EventAt {
                            pattern: *p,
                            offset: 3,
                            calls: Calls::new(),
                        },
                    );
                    h.event_wire(key + 5000, key);
                }
                Kind::Gain(g) => h.add(key, Gain(*g)),
                Kind::Latency(l) => h.add(key, LatencyDelay(*l)),
                Kind::RestGain(g) => h.add(
                    key,
                    RestGain {
                        g: *g,
                        work: 0,
                        calls: Calls::new(),
                        early_out: true,
                    },
                ),
                Kind::RestPole(a) => h.add(
                    key,
                    RestPole {
                        a: *a,
                        b: 0.5,
                        calls: Calls::new(),
                    },
                ),
                Kind::RestDelay(l) => h.add(
                    key,
                    RestDelayFx {
                        len: *l,
                        calls: Calls::new(),
                    },
                ),
            }
        }
        for o in &spec.outputs {
            h.output(*o);
        }
        for (to, sources) in &spec.sources {
            for from in sources {
                h.wire(*from, *to);
            }
        }
        h.commit();
        h
    }

    fn sizes(seed: u64) -> Vec<usize> {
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
    fn random_graphs_with_silent_sources_render_the_same_bits_and_skip_the_same_calls_at_any_worker_count()
     {
        let mut skipped_total = 0u64;
        for seed in 1..=60u64 {
            let spec = random_spec(seed);
            let sizes = sizes(seed);
            let mut reference: Option<(Vec<Rendered>, u64)> = None;
            for workers in [0usize, 1, 3, 7] {
                let mut h = build(&spec, workers);
                let got: Vec<Rendered> = sizes.iter().map(|&n| h.render(n)).collect();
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
        }
        // The generator reaches the rule: calls were skipped.
        assert!(skipped_total > 0);
    }
}
