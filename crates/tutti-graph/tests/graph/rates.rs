//! Event rates: an event output's rate is at most `κ` events in any `μ` consecutive frames, `μ`
//! being the largest block. A source states its own (`FixedRate`); a node that passes events on
//! states `b + Σ aᵢ × rate(inputᵢ)` (`RelativeRate`), and the graph computes every port's rate
//! from the wiring. A push past a port's rate is refused and counted for the node; a line loses
//! nothing for an honest source.

use crate::nodes::{
    Adder, Burst, Chord, Counter, EventLatency, Gain, Greedy, LatencyDelay, Log, Merge, Overadd,
    Recorder, Transpose, log, note,
};
use crate::rig::graph_f64;
use std::sync::{Arc, Mutex};
use tutti_graph::RateFloors;
use tutti_graph::{
    AudioOutput, ChannelMap, Declaration, EventInput, EventMut, EventOutput, EventSink,
    EventSource, FixedRate, Graph, Io, Latency, Node, NodeKey, Port, PrepareError, Processor, Rate,
    RenderConfig, Renderer, Samples, Timed, Ump, Wire,
};
use tutti_graph_memory::UNIT;

fn k(n: u64) -> NodeKey {
    NodeKey::new(n)
}

fn tag(frame: u64) -> Ump {
    Ump::from_words(&[0x2090_0000 | (frame as u32 & 0xffff)]).unwrap()
}

fn tag_of(value: &Ump) -> u64 {
    u64::from(value.words()[0] & 0xffff)
}

fn render_blocks(renderer: &mut Renderer<f64>, plan: &[usize]) {
    for &n in plan {
        renderer.render(Samples::new(n), |_, _, _| {});
    }
}

/// The event source port of node `n`: its output, or the output side of its in-place port.
fn source_of(graph: &Graph<f64>, n: u64) -> Port<EventSource> {
    let declaration = graph.topology().declaration(k(n)).unwrap();
    match declaration.event_outputs().indices::<1>() {
        Ok([port]) => Port::new(k(n), EventSource::Output(port)),
        Err(_) => {
            let [port]: [EventMut; 1] = declaration.event_muts().indices().unwrap();
            Port::new(k(n), EventSource::Mut(port))
        }
    }
}

/// The event sink port of node `n`: its input, or the input side of its in-place port.
fn sink_of(graph: &Graph<f64>, n: u64) -> Port<EventSink> {
    let declaration = graph.topology().declaration(k(n)).unwrap();
    match declaration.event_inputs().indices::<1>() {
        Ok([port]) => Port::new(k(n), EventSink::Input(port)),
        Err(_) => {
            let [port]: [EventMut; 1] = declaration.event_muts().indices().unwrap();
            Port::new(k(n), EventSink::Mut(port))
        }
    }
}

fn audio_wire(graph: &Graph<f64>, from: u64, to: u64) -> Wire {
    let [out] = graph
        .topology()
        .declaration(k(from))
        .unwrap()
        .audio_outputs()
        .indices()
        .unwrap();
    let [input] = graph
        .topology()
        .declaration(k(to))
        .unwrap()
        .audio_inputs()
        .indices()
        .unwrap();
    Wire::audio(Port::new(k(from), out), Port::new(k(to), input))
}

fn refused(graph: &Graph<f64>, node: u64) -> u64 {
    graph.node_metrics(k(node)).unwrap().refused_events()
}

// ---------------------------------------------------------------- sources and sinks of the rate tests

/// Where a source puts its `kappa` events in each window of `mu` frames, by absolute frame.
#[derive(Clone, Copy, Debug)]
enum Pattern {
    /// One event every `mu / kappa` frames.
    Spread,
    /// All `kappa` events at the frames that are `phase` past a multiple of `mu`.
    Bunched(usize),
}

impl Pattern {
    /// The events at absolute frame `t`.
    fn at(self, t: u64, kappa: usize, mu: usize) -> usize {
        match self {
            Self::Spread => usize::from(t.is_multiple_of((mu / kappa) as u64)),
            Self::Bunched(phase) => {
                if t % mu as u64 == phase as u64 {
                    kappa
                } else {
                    0
                }
            }
        }
    }
}

/// An honest source: exactly `kappa` events in every window of `mu` frames, wherever the blocks fall.
struct RateSource {
    kappa: usize,
    pattern: Pattern,
}
struct RateSourceP {
    kappa: usize,
    mu: usize,
    pattern: Pattern,
    frame: u64,
    out: EventOutput,
}
impl Node<f64> for RateSource {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .event_output(FixedRate::new(self.kappa as u32).unwrap())
            .build()?;
        let [out] = d.event_outputs().indices()?;
        Ok((
            d,
            Box::new(RateSourceP {
                kappa: self.kappa,
                mu: config.max_block.get(),
                pattern: self.pattern,
                frame: 0,
                out,
            }),
        ))
    }
}
impl Processor<f64> for RateSourceP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let n = io.block_frames().get();
        let mut out = io.event_output(self.out);
        for offset in 0..n {
            let t = self.frame + offset as u64;
            for _ in 0..self.pattern.at(t, self.kappa, self.mu) {
                let _ = out.push(Timed {
                    offset: Samples::new(offset),
                    value: tag(t),
                });
            }
        }
        self.frame += n as u64;
    }
}

/// A source that pushes `kappa` events at the start of each block: of its first `bursts` blocks,
/// or of every block when `bursts` is `None`.
struct Bursts {
    kappa: usize,
    bursts: Option<u32>,
}
struct BurstsP {
    kappa: usize,
    bursts: Option<u32>,
    block: u32,
    out: EventOutput,
}
impl Node<f64> for Bursts {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .event_output(FixedRate::new(self.kappa as u32).unwrap())
            .build()?;
        let [out] = d.event_outputs().indices()?;
        Ok((
            d,
            Box::new(BurstsP {
                kappa: self.kappa,
                bursts: self.bursts,
                block: 0,
                out,
            }),
        ))
    }
}
impl Processor<f64> for BurstsP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut out = io.event_output(self.out);
        if self.bursts.is_none_or(|bursts| self.block < bursts) {
            for i in 0..self.kappa {
                let _ = out.push(Timed {
                    offset: Samples::ZERO,
                    value: tag(u64::from(self.block) * 100 + i as u64),
                });
            }
        }
        self.block += 1;
    }
}

/// The events a sink saw: the frame each arrived at and its tag.
type Seen = Arc<Mutex<Vec<(u64, u64)>>>;

/// Records the frame (counted from the first block) and tag of each event, and writes silence.
struct Sink(Seen);
struct SinkP {
    seen: Seen,
    frame: u64,
    events: EventInput,
    out: AudioOutput,
}
impl Node<f64> for Sink {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_input(ChannelMap::MONO)
            .event_input()
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [events] = d.event_inputs().indices()?;
        let [out] = d.audio_outputs().indices()?;
        Ok((
            d,
            Box::new(SinkP {
                seen: self.0.clone(),
                frame: 0,
                events,
                out,
            }),
        ))
    }
}
impl Processor<f64> for SinkP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let n = io.block_frames().get();
        {
            let mut seen = self.seen.lock().unwrap();
            for e in io.event_input(self.events).iter() {
                if seen.len() < seen.capacity() {
                    seen.push((self.frame + e.offset.get() as u64, tag_of(e.value)));
                }
            }
        }
        let (_, mut outputs) = io.audio();
        outputs.get_mut(self.out).plane_mut(0).fill(0.0);
        self.frame += n as u64;
    }
}

/// The block lengths a render uses.
#[derive(Clone, Copy, Debug)]
enum Blocks {
    Fixed(usize),
    /// Lengths from 1 to `mu`, from a xorshift generator of this seed.
    Random(u64),
}

/// The block lengths that cover `total` frames, the last one cut to fit.
fn plan_blocks(blocks: Blocks, mu: usize, total: usize) -> Vec<usize> {
    let mut state = match blocks {
        Blocks::Random(seed) => seed | 1,
        Blocks::Fixed(_) => 1,
    };
    let mut plan = Vec::new();
    let mut done = 0;
    while done < total {
        let n = match blocks {
            Blocks::Fixed(n) => n,
            Blocks::Random(_) => {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                1 + (state >> 33) as usize % mu
            }
        }
        .min(total - done);
        plan.push(n);
        done += n;
    }
    plan
}

struct Rendered {
    seen: Vec<(u64, u64)>,
    refused: u64,
    lost_line_events: u64,
    panicked: bool,
}

/// `source -> sink` as an event wire that waits `length` frames (the sink follows
/// `Counter -> LatencyDelay(length)`), rendered over `plan`.
fn render_graph(source: Box<dyn Node<f64>>, mu: usize, length: usize, plan: &[usize]) -> Rendered {
    let (mut graph, mut renderer, _log) = graph_f64(0, mu);
    let seen: Seen = Arc::new(Mutex::new(Vec::with_capacity(1 << 14)));
    graph.add(k(1), source).unwrap();
    graph.add(k(2), Box::new(Counter(1.0))).unwrap();
    graph.add(k(3), Box::new(LatencyDelay(length))).unwrap();
    graph.add(k(4), Box::new(Sink(seen.clone()))).unwrap();
    let speaker = graph.add_output(k(5), ChannelMap::MONO).unwrap();
    for wire in [
        Wire::event(source_of(&graph, 1), sink_of(&graph, 4)),
        audio_wire(&graph, 2, 3),
        audio_wire(&graph, 3, 4),
    ] {
        graph.connect(wire).unwrap();
    }
    let [s_out] = graph
        .topology()
        .declaration(k(4))
        .unwrap()
        .audio_outputs()
        .indices()
        .unwrap();
    graph
        .connect(Wire::audio(Port::new(k(4), s_out), speaker))
        .unwrap();
    graph.commit().unwrap();
    render_blocks(&mut renderer, plan);
    let mut seen = seen.lock().unwrap().clone();
    seen.sort_unstable();
    Rendered {
        seen,
        refused: refused(&graph, 1),
        lost_line_events: graph.metrics().lost_line_events(),
        panicked: graph.node_metrics(k(1)).unwrap().panicked(),
    }
}

/// What a source of `pattern` emits at frames before `end - length`, each arriving `length` frames
/// later, as `(arrival, tag)`.
fn expected(
    pattern: Pattern,
    kappa: usize,
    mu: usize,
    length: usize,
    end: usize,
) -> Vec<(u64, u64)> {
    let mut all = Vec::new();
    for t in 0..end as u64 {
        if t + (length as u64) < end as u64 {
            for _ in 0..pattern.at(t, kappa, mu) {
                all.push((t + length as u64, t));
            }
        }
    }
    all.sort_unstable();
    all
}

/// An honest source feeds an event wire delayed `length` frames, rendered in blocks of every kind:
/// every event arrives exactly `length` frames later, the line loses none and the renderer refuses
/// none.
#[test]
fn an_honest_source_loses_nothing_on_a_delayed_wire_at_any_block_size() {
    let cases: [(usize, usize, &[usize]); 2] = [
        (64, 4, &[1, 5, 63, 64, 65, 100, 128, 5 * 64 + 7, 640]),
        (8, 2, &[1, 3, 8, 9, 20, 40, 80]),
    ];
    for (mu, kappa, lengths) in cases {
        let patterns = [
            Pattern::Spread,
            Pattern::Bunched(0),
            Pattern::Bunched(mu / 2),
            Pattern::Bunched(mu - 1),
        ];
        let blocks = [
            Blocks::Fixed(mu),
            Blocks::Fixed(mu / 2),
            Blocks::Fixed(16.min(mu)),
            Blocks::Fixed(3),
            Blocks::Fixed(1),
            Blocks::Random(0x9e37_79b9_7f4a_7c15),
            Blocks::Random(12345),
        ];
        for &length in lengths {
            for pattern in patterns {
                let end = length + 5 * mu;
                for &b in &blocks {
                    let plan = plan_blocks(b, mu, end);
                    let got =
                        render_graph(Box::new(RateSource { kappa, pattern }), mu, length, &plan);
                    let context =
                        format!("mu {mu} kappa {kappa} length {length} {pattern:?} {b:?}");
                    assert_eq!(
                        got.seen,
                        expected(pattern, kappa, mu, length, end),
                        "{context}"
                    );
                    assert_eq!(got.refused, 0, "an honest source was refused: {context}");
                    assert_eq!(got.lost_line_events, 0, "the line lost events: {context}");
                    assert!(!got.panicked);
                }
            }
        }
    }
}

/// A source whose events are bunched at every phase of its window, rendered in every fixed block
/// length, fills the line as far as a source can and loses nothing on a wire delayed across and
/// past window boundaries.
#[test]
fn a_bunched_source_at_every_phase_and_block_length_loses_nothing_on_a_delayed_wire() {
    let (mu, kappa) = (8usize, 2usize);
    for length in [1usize, 7, 8, 9, 16, 17, 24] {
        let end = length + 4 * mu;
        for phase in 0..mu {
            let pattern = Pattern::Bunched(phase);
            for n in 1..=mu {
                let plan = plan_blocks(Blocks::Fixed(n), mu, end);
                let got = render_graph(Box::new(RateSource { kappa, pattern }), mu, length, &plan);
                let context = format!("length {length} phase {phase} block {n}");
                assert_eq!(got.refused, 0, "{context}");
                assert_eq!(got.lost_line_events, 0, "{context}");
                assert_eq!(
                    got.seen,
                    expected(pattern, kappa, mu, length, end),
                    "{context}"
                );
            }
        }
    }
}

/// A node that pushes `kappa` events in each of two 16-frame blocks within one window of `mu = 64`
/// frames is refused exactly `kappa` events, those of the second burst: they are counted for the
/// node and never reach the sink, and the line of the wire loses nothing.
#[test]
fn events_past_the_rate_are_refused_and_counted_in_the_nodes_metrics() {
    let (mu, kappa, length) = (64, 4, 40);
    let plan = vec![16; 12];
    let got = render_graph(
        Box::new(Bursts {
            kappa,
            bursts: Some(2),
        }),
        mu,
        length,
        &plan,
    );
    assert_eq!(got.refused, kappa as u64, "exactly the second burst");
    // Only the first burst arrived: block 0, offset 0, `length` frames later.
    assert_eq!(
        got.seen,
        vec![
            (length as u64, 0),
            (length as u64, 1),
            (length as u64, 2),
            (length as u64, 3)
        ]
    );
    assert_eq!(got.lost_line_events, 0);
    assert!(!got.panicked);

    // The same burst alone is honest.
    let got = render_graph(
        Box::new(Bursts {
            kappa,
            bursts: Some(1),
        }),
        mu,
        length,
        &plan,
    );
    assert_eq!((got.refused, got.seen.len()), (0, kappa));

    // A source that bursts in every block is cut to `kappa` events in each window of 64 frames:
    // four 16-frame blocks make a window, so of 16 blocks of 4 events, 4 windows admit 4 each.
    let got = render_graph(
        Box::new(Bursts {
            kappa,
            bursts: None,
        }),
        mu,
        length,
        &[16; 16],
    );
    assert_eq!(got.refused, 48);
}

// ---------------------------------------------------------------- relative rates

struct Rig {
    graph: Graph<f64>,
    renderer: Renderer<f64>,
    max_block: usize,
    _drain: tutti_graph::LogDrain,
}

impl Rig {
    fn new(max_block: usize) -> Self {
        let (graph, renderer, drain) = graph_f64(0, max_block);
        Self {
            graph,
            renderer,
            max_block,
            _drain: drain,
        }
    }

    fn add(&mut self, key: u64, node: impl Node<f64> + 'static) {
        self.graph.add(k(key), Box::new(node)).unwrap();
    }

    fn ewire(&mut self, from: u64, to: u64) {
        let wire = Wire::event(source_of(&self.graph, from), sink_of(&self.graph, to));
        self.graph.connect(wire).unwrap();
    }

    /// An audio path of `length` frames to an output, so the graph aligns to `length` and an event
    /// recorder fed through a node of that latency reads the render's own frames.
    fn align(&mut self, length: usize) {
        self.add(900, Counter(1.0));
        self.add(901, LatencyDelay(length));
        let output = self.graph.add_output(k(902), ChannelMap::MONO).unwrap();
        let wire = audio_wire(&self.graph, 900, 901);
        self.graph.connect(wire).unwrap();
        let [out] = self
            .graph
            .topology()
            .declaration(k(901))
            .unwrap()
            .audio_outputs()
            .indices()
            .unwrap();
        self.graph
            .connect(Wire::audio(Port::new(k(901), out), output))
            .unwrap();
    }

    fn commit(&mut self) {
        self.graph.commit().unwrap();
    }

    fn render(&mut self, blocks: usize) {
        render_blocks(&mut self.renderer, &vec![self.max_block; blocks]);
    }

    /// The rate the graph computes for the events that leave node `node`.
    fn rate(&self, node: u64) -> Rate {
        rate_of(&self.graph, node)
    }

    fn refused(&self, node: u64) -> u64 {
        refused(&self.graph, node)
    }

    fn lost_line_events(&self) -> u64 {
        self.graph.metrics().lost_line_events()
    }
}

fn rate_of(graph: &Graph<f64>, node: u64) -> Rate {
    graph
        .topology()
        .event_rates(&RateFloors::new())
        .source(source_of(graph, node))
        .unwrap()
}

/// The frame and word of every event a burst of `count` emits in block `block`, as `Burst` spreads
/// them.
fn burst(count: usize, block_frames: usize, block: u64) -> Vec<(u64, u32)> {
    (0..count)
        .map(|i| {
            (
                block * block_frames as u64 + (i * block_frames / count) as u64,
                note(30 + (i % 90) as u32, 1 + (i / 90) as u32 % 100),
            )
        })
        .collect()
}

fn sorted(mut events: Vec<(u64, u32)>) -> Vec<(u64, u32)> {
    events.sort();
    events
}

fn heard(log: &Log) -> Vec<(u64, u32)> {
    log.lock().unwrap().clone()
}

/// A transposer (`b = 0`) after a source of rate 256, where a port that declared its own capacity
/// of 64 would cut the input to 64 events: every event arrives, each transposed, in every block,
/// and no push is refused.
#[test]
fn a_transposer_after_a_source_of_rate_256_loses_nothing() {
    let mut rig = Rig::new(64);
    let seen = log();
    rig.add(1, Burst(256));
    rig.add(2, Transpose(1));
    rig.add(3, Recorder(seen.clone()));
    rig.ewire(1, 2);
    rig.ewire(2, 3);
    rig.commit();
    assert_eq!(rig.rate(1), Rate::new(256));
    assert_eq!(
        rig.rate(2),
        Rate::new(256),
        "an in-place port with b = 0 has its input's rate"
    );
    rig.render(3);
    let want: Vec<(u64, u32)> = (0..3)
        .flat_map(|block| burst(256, 64, block))
        .map(|(frame, word)| (frame, word + (1 << 8)))
        .collect();
    assert_eq!(want.len(), 3 * 256);
    assert_eq!(heard(&seen), want);
    assert_eq!((rig.refused(1), rig.refused(2)), (0, 0));
}

/// The same events with the transposer's input also read by a recorder: the events the recorder
/// reads are the source's, untouched, and the transposer's output is as large as its input.
#[test]
fn an_event_input_read_by_two_nodes_gives_each_every_event() {
    let mut rig = Rig::new(64);
    let (through, direct) = (log(), log());
    rig.add(1, Burst(256));
    rig.add(2, Transpose(1));
    rig.add(3, Recorder(through.clone()));
    rig.add(4, Recorder(direct.clone()));
    rig.ewire(1, 2);
    rig.ewire(2, 3);
    rig.ewire(1, 4);
    rig.commit();
    rig.render(2);
    let plain: Vec<(u64, u32)> = (0..2).flat_map(|b| burst(256, 64, b)).collect();
    assert_eq!(heard(&direct), plain);
    let shifted: Vec<(u64, u32)> = plain.iter().map(|&(f, w)| (f, w + (1 << 8))).collect();
    assert_eq!(heard(&through), shifted);
    assert_eq!((rig.refused(1), rig.refused(2)), (0, 0));
}

/// A chord generator (`a = 3`, `b = 0`) after a source of rate κ has rate 3κ, a delay after it is
/// sized from 3κ, and every event arrives at its frame after the wait.
#[test]
fn a_chord_generator_after_a_source_of_rate_kappa_has_rate_3_kappa_and_its_delayed_wire_loses_nothing()
 {
    let (mu, kappa, wait) = (32usize, 6usize, 40usize);
    let mut rig = Rig::new(mu);
    let seen = log();
    rig.add(1, Burst(kappa));
    rig.add(2, Chord(3));
    rig.add(3, EventLatency(wait));
    rig.add(4, Recorder(seen.clone()));
    rig.align(wait);
    // The recorder hears the chord through a tap of `wait` frames, and through a node of that latency.
    rig.ewire(1, 2);
    rig.ewire(2, 4);
    rig.ewire(2, 3);
    rig.ewire(3, 4);
    rig.commit();
    assert_eq!(rig.rate(1), Rate::new(kappa as u64));
    assert_eq!(rig.rate(2), Rate::new(3 * kappa as u64));
    assert_eq!(rig.rate(3), Rate::new(3 * kappa as u64));
    let blocks = 5u64;
    rig.render(blocks as usize);
    let mut want = Vec::new();
    for block in 0..blocks {
        for (frame, word) in burst(kappa, mu, block) {
            for step in 0..3 {
                // Twice: from the tap and through the latency node.
                want.push((frame + wait as u64, word + step));
                want.push((frame + wait as u64, word + step));
            }
        }
    }
    want.retain(|&(frame, _)| frame < blocks * mu as u64);
    assert!(want.len() > 4 * kappa);
    assert_eq!(sorted(heard(&seen)), sorted(want));
    assert_eq!(rig.refused(2), 0);
    assert_eq!(rig.lost_line_events(), 0);
}

/// A merger whose output rate is `in1 + in2` (`b = 0`, a term of `1 ×` for each input) after
/// sources of rates 5 and 7 has rate 12, a delay after it is sized from 12, and every event of both
/// sources arrives at its frame after the wait.
#[test]
fn a_merger_of_two_inputs_has_the_sum_of_their_rates_and_its_delayed_wire_loses_nothing() {
    let (mu, wait) = (32usize, 40usize);
    let mut rig = Rig::new(mu);
    let seen = log();
    rig.add(1, Burst(5));
    rig.add(2, Burst(7));
    rig.add(3, Merge);
    rig.add(4, EventLatency(wait));
    rig.add(5, Recorder(seen.clone()));
    rig.align(wait);
    let [first, second] = rig
        .graph
        .topology()
        .declaration(k(3))
        .unwrap()
        .event_inputs()
        .indices()
        .unwrap();
    for (from, to) in [(1, first), (2, second)] {
        let wire = Wire::event(source_of(&rig.graph, from), Port::new(k(3), to));
        rig.graph.connect(wire).unwrap();
    }
    rig.ewire(3, 5);
    rig.ewire(3, 4);
    rig.ewire(4, 5);
    rig.commit();
    assert_eq!(rig.rate(1), Rate::new(5));
    assert_eq!(rig.rate(2), Rate::new(7));
    assert_eq!(rig.rate(3), Rate::new(12), "the output follows both inputs");
    assert_eq!(rig.rate(4), Rate::new(12));
    let blocks = 5u64;
    rig.render(blocks as usize);
    let mut want = Vec::new();
    for block in 0..blocks {
        for (frame, word) in burst(5, mu, block).into_iter().chain(burst(7, mu, block)) {
            // Twice: from the tap and through the latency node.
            want.push((frame + wait as u64, word));
            want.push((frame + wait as u64, word));
        }
    }
    want.retain(|&(frame, _)| frame < blocks * mu as u64);
    assert!(want.len() > 2 * 12);
    assert_eq!(sorted(heard(&seen)), sorted(want));
    assert_eq!((rig.refused(3), rig.refused(4)), (0, 0));
    assert_eq!(rig.lost_line_events(), 0);
}

/// Two sources of rates 5 and 7 into a chord of `a = 2` (input 12, output 24) into an in-place port
/// that adds 3 and also takes the first source directly (input 24 + 5 = 29, output 32); an unwired
/// chord has rate 0 and an unwired adder has rate `b` = 3.
#[test]
fn rates_propagate_through_a_chain_and_a_sum_to_the_hand_figures() {
    let mut rig = Rig::new(64);
    let seen = log();
    rig.add(1, Burst(5));
    rig.add(2, Burst(7));
    rig.add(3, Chord(2));
    rig.add(4, Adder(3));
    rig.add(5, Recorder(seen.clone()));
    rig.add(7, Chord(4));
    rig.add(8, Adder(3));
    rig.ewire(1, 3);
    rig.ewire(2, 3);
    rig.ewire(3, 4);
    rig.ewire(1, 4);
    rig.ewire(4, 5);
    rig.commit();
    let graph = &rig.graph;
    let rates = graph.topology().event_rates(&RateFloors::new());
    assert_eq!(rates.source(source_of(graph, 1)), Some(Rate::new(5)));
    assert_eq!(rates.source(source_of(graph, 2)), Some(Rate::new(7)));
    assert_eq!(
        rates.sink(sink_of(graph, 3)),
        Some(Rate::new(12)),
        "a sum adds its sources' rates"
    );
    assert_eq!(rates.source(source_of(graph, 3)), Some(Rate::new(24)));
    assert_eq!(rates.sink(sink_of(graph, 4)), Some(Rate::new(29)));
    assert_eq!(
        rates.source(source_of(graph, 4)),
        Some(Rate::new(32)),
        "a = 1 and b = 3 over 29"
    );
    assert_eq!(rates.sink(sink_of(graph, 5)), Some(Rate::new(32)));
    assert_eq!(
        rates.source(source_of(graph, 7)),
        Some(Rate::ZERO),
        "an unwired input has rate 0"
    );
    assert_eq!(
        rates.source(source_of(graph, 8)),
        Some(Rate::new(3)),
        "so the output's rate is b"
    );
    rig.render(2);
    // Per block: the chord's 24 events and the first source's 5.
    assert_eq!(heard(&seen).len(), 2 * 29);
}

/// A node that pushes past the rate the graph computed for it is refused at the push, and the count
/// is the node's own.
#[test]
fn a_node_that_pushes_past_its_computed_rate_is_refused_at_the_push_and_counted_for_that_node() {
    let mut rig = Rig::new(64);
    let (from_greedy, from_overadd) = (log(), log());
    rig.add(1, Burst(4));
    rig.add(2, Greedy);
    rig.add(3, Recorder(from_greedy.clone()));
    rig.add(4, Overadd);
    rig.add(5, Recorder(from_overadd.clone()));
    rig.add(6, Chord(2));
    rig.add(7, Recorder(log()));
    rig.ewire(1, 2);
    rig.ewire(2, 3);
    rig.ewire(1, 4);
    rig.ewire(4, 5);
    rig.ewire(1, 6);
    rig.ewire(6, 7);
    rig.commit();
    assert_eq!(
        rig.rate(2),
        Rate::new(4),
        "relative, a = 1, over a source of 4"
    );
    assert_eq!(rig.rate(4), Rate::new(5), "4 in and 1 added");
    let blocks = 3u64;
    rig.render(blocks as usize);
    // The greedy node pushes 8 and only the first 4 fit; the rest are refused in every block,
    // counted for it alone.
    assert_eq!(rig.refused(2), 4 * blocks);
    assert_eq!(heard(&from_greedy).len(), 4 * blocks as usize);
    // The adder keeps the 4 it carried and one of its three extra events; two are refused in
    // every block.
    assert_eq!(rig.refused(4), 2 * blocks);
    assert_eq!(heard(&from_overadd).len(), 5 * blocks as usize);
    // The honest nodes are refused nothing.
    assert_eq!((rig.refused(1), rig.refused(6)), (0, 0));
    assert!(!rig.graph.node_metrics(k(2)).unwrap().panicked());
}

/// A chord of `a = u32::MAX` after a source of rate 1000 has the exact rate `1000 × (2³² − 1)`,
/// which no buffer holds but which the arithmetic keeps apart from saturation. The rate that does
/// saturate is refused at compile by
/// `commit::a_rate_that_saturates_is_refused_at_compile_and_the_running_plan_stays`.
#[test]
fn a_rate_below_saturation_is_exact() {
    let mut rig = Rig::new(64);
    rig.add(1, Burst(1000));
    rig.add(2, Chord(u32::MAX));
    rig.ewire(1, 2);
    let rate = rig.rate(2);
    assert_eq!(rate, Rate::new(1000 * u64::from(u32::MAX)));
    assert!(!rate.is_saturated());
}

/// Wiring a second source into the chord's input doubles its rate: after the commit the rates
/// follow it, and every event of the render, before the swap, across it and after, arrives exactly
/// once at its frame.
#[test]
fn an_edit_of_the_sources_rate_recomputes_the_rates_and_the_render_stays_exact_across_the_swap() {
    let (mu, kappa, wait) = (32usize, 6usize, 40usize);
    let mut rig = Rig::new(mu);
    let seen = log();
    rig.add(1, Burst(kappa));
    rig.add(2, Chord(3));
    rig.add(3, EventLatency(wait));
    rig.add(4, Recorder(seen.clone()));
    rig.add(5, Burst(kappa));
    rig.align(wait);
    rig.ewire(1, 2);
    rig.ewire(2, 4);
    rig.ewire(2, 3);
    rig.ewire(3, 4);
    rig.commit();
    let kappa_rate = kappa as u64;
    assert_eq!(rig.rate(2), Rate::new(3 * kappa_rate));
    rig.render(3);
    // The edit: a second source feeds the chord. The graph's rates follow it at once.
    rig.ewire(5, 2);
    assert_eq!(rig.rate(2), Rate::new(6 * kappa_rate));
    rig.commit();
    assert_eq!(
        rig.rate(3),
        Rate::new(6 * kappa_rate),
        "the latency node follows the chord"
    );
    rig.render(5);
    // Blocks 0 to 2 had one source, blocks 3 to 7 have two; each chord event is heard twice,
    // `wait` frames late.
    let blocks = 8u64;
    let mut want = Vec::new();
    for block in 0..blocks {
        let mut sources = burst(kappa, mu, block);
        if block >= 3 {
            sources.extend(burst(kappa, mu, block));
        }
        for (frame, word) in sources {
            for step in 0..3 {
                want.push((frame + wait as u64, word + step));
                want.push((frame + wait as u64, word + step));
            }
        }
    }
    want.retain(|&(frame, _)| frame < blocks * mu as u64);
    assert!(want.len() > 4 * kappa);
    assert_eq!(sorted(heard(&seen)), sorted(want));
    assert_eq!(rig.refused(2), 0);
    assert_eq!(rig.lost_line_events(), 0, "growing a rate loses nothing");
}

// ---------------------------------------------------------------- the memory an edit takes

/// The largest block of the memory tests.
const MU: usize = 128;

/// `chains` counters, chain `i` through a gain and a latency node of `13 (i + 1)` frames into one
/// output, so that every chain but the longest waits for the longest and has a delay line of its
/// own, `13 (chains - 1 - i)` frames long, read from the output of its latency node.
fn chains(graph: &mut Graph<f64>, chains: u64) {
    graph.add_output(k(900), ChannelMap::MONO).unwrap();
    for i in 0..chains {
        let c = 10 * (i + 1);
        graph.add(k(c), Box::new(Counter(1.0 + i as f64))).unwrap();
        graph.add(k(c + 1), Box::new(Gain(0.5))).unwrap();
        latency_node(graph, c + 2, 13 * (i as usize + 1));
        for wire in [audio_wire(graph, c, c + 1), audio_wire(graph, c + 1, c + 2)] {
            graph.connect(wire).unwrap();
        }
        to_output(graph, c + 2);
    }
}

fn latency_node(graph: &mut Graph<f64>, key: u64, frames: usize) {
    graph.add(k(key), Box::new(LatencyDelay(frames))).unwrap();
}

fn to_output(graph: &mut Graph<f64>, from: u64) {
    let [out] = graph
        .topology()
        .declaration(k(from))
        .unwrap()
        .audio_outputs()
        .indices()
        .unwrap();
    let [input] = graph
        .topology()
        .declaration(k(900))
        .unwrap()
        .audio_inputs()
        .indices()
        .unwrap();
    graph
        .connect(Wire::audio(
            Port::new(k(from), out),
            Port::new(k(900), input),
        ))
        .unwrap();
}

/// The bytes the memory gives a ring of `length` frames of one mono `f64` plane, with the block
/// being fed: `ℓ + μ` frames, in whole units.
fn ring_bytes(length: usize) -> usize {
    ((length + MU) * size_of::<f64>()).div_ceil(UNIT) * UNIT
}

/// Renders blocks until `frames` frames are fed, so every ring the swap linked to an older one has
/// let it go, and frees what the renderer let go of.
fn render_and_collect(graph: &mut Graph<f64>, renderer: &mut Renderer<f64>, frames: usize) {
    render_blocks(renderer, &vec![MU; frames.div_ceil(MU)]);
    graph.collect();
}

/// An edit that moves a line to a shorter length keeps its ring, so the commit takes the new
/// instance's values and no ring: what the memory holds beyond the old instance is one instance's
/// values, and once the old instance is freed it holds the old rings and nothing else.
#[test]
fn an_edit_takes_only_what_the_old_instance_cannot_give() {
    let (mut graph, mut renderer, _drain) = graph_f64(0, MU);
    chains(&mut graph, 8);
    graph.commit().unwrap();
    render_and_collect(&mut graph, &mut renderer, 2 * MU);
    let before = graph.memory().allocated();
    // The seven shorter chains wait `13 (7 - i)` frames for the longest, of 104.
    let rings: usize = (0..7).map(|i| ring_bytes(13 * (7 - i))).sum();
    let instance = before - rings;

    // The first chain's latency node becomes one of 26 frames: its line is 78 frames long instead
    // of 91, and the ring of 91 + 128 frames holds it. The alignment stays 104.
    graph.remove(k(12)).unwrap();
    latency_node(&mut graph, 12, 26);
    let wire = audio_wire(&graph, 11, 12);
    graph.connect(wire).unwrap();
    to_output(&mut graph, 12);
    graph.commit().unwrap();
    let both = graph.memory().allocated();
    assert_eq!(
        both - before,
        instance,
        "the commit takes the values of a new instance and no ring"
    );
    render_and_collect(&mut graph, &mut renderer, 2 * MU);
    assert_eq!(graph.memory().allocated(), before);
}

/// An edit that raises the alignment lengthens the wait of every shorter path, so every line has a
/// new length no ring of its own can hold: each takes a new ring, `ℓ + μ` frames, the old ones are
/// freed once the new ones no longer read them, and the memory holds the new rings and one instance.
#[test]
fn an_edit_that_raises_the_alignment_gives_every_line_a_new_ring() {
    let (mut graph, mut renderer, _drain) = graph_f64(0, MU);
    chains(&mut graph, 8);
    graph.commit().unwrap();
    render_and_collect(&mut graph, &mut renderer, 2 * MU);
    let before = graph.memory().allocated();
    let rings: usize = (0..7).map(|i| ring_bytes(13 * (7 - i))).sum();
    let instance = before - rings;

    // The longest chain's latency node goes from 104 to 117 frames: the alignment is 117, and the
    // seven lines are 13 frames longer.
    graph.remove(k(82)).unwrap();
    latency_node(&mut graph, 82, 117);
    let wire = audio_wire(&graph, 81, 82);
    graph.connect(wire).unwrap();
    to_output(&mut graph, 82);
    graph.commit().unwrap();
    let longer: usize = (0..7).map(|i| ring_bytes(13 * (8 - i))).sum();
    assert_eq!(
        graph.memory().allocated() - before,
        instance + longer,
        "the commit takes a new instance and a ring for each line"
    );
    // The old rings stay while the new ones read the frames before the swap from them.
    render_and_collect(&mut graph, &mut renderer, 2 * MU);
    assert_eq!(graph.memory().allocated(), instance + longer);
}
