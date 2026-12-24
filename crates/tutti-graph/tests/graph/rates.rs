//! Event rates: an event output's rate is at most `rate` events in any `max_block` consecutive frames,
//! `max_block` being the largest block. A source states its own (`FixedRate`); a node that passes events on
//! states a constant plus a factor times the rate of each input (`RelativeRate`), and the graph computes every port's rate
//! from the wiring. A push past a port's rate is refused and counted for the node; a line loses
//! nothing for an honest source.

use crate::nodes::{
    Adder, Burst, Chord, Counter, EventLatency, EventLog, Gain, Greedy, LatencyDelay, Merge,
    Overadd, Pattern, RateSource, Recorder, RenderedRecorder, StartBursts, Transpose, event_log,
    note_on_word,
};
use crate::rig::{
    Rng, add_speaker, audio_wire, declaration_of, event_source, event_wire, graph_f64, key,
};
use std::sync::{Arc, Mutex};
use tutti_graph::port::{EventSink, EventSource};
use tutti_graph::topology::Lifetimes;
use tutti_graph::{
    AudioOutput, ChannelMap, Declaration, EventInput, Graph, Io, Node, Port, PrepareContext,
    PrepareError, Processor, Rate, Renderer, Samples, Wire,
};

fn render_blocks(renderer: &mut Renderer<f64>, plan: &[usize]) {
    for &n in plan {
        renderer.render(Samples::new(n), |_, _, _| {});
    }
}

/// The event source port of node `n`: its output, or the output side of its in-place port.
fn source_of(graph: &Graph<f64>, number: u64) -> Port<EventSource> {
    event_source(key(number), declaration_of(graph, number))
}

/// The event sink port of node `n`: its input, or the input side of its in-place port.
fn sink_of(graph: &Graph<f64>, number: u64) -> Port<EventSink> {
    crate::rig::event_sink(key(number), declaration_of(graph, number))
}

fn refused_events(graph: &Graph<f64>, node: u64) -> u64 {
    graph.node_metrics(key(node)).unwrap().refused_events()
}

/// The events a sink saw: the frame each arrived at and its tag.
type SeenEvents = Arc<Mutex<Vec<(u64, u64)>>>;

/// Records the frame (counted from the first block) and tag of each event, and writes silence. Its audio input gives it
/// the arrival of the audio path that feeds it, so the frames it counts are the render's.
struct Sink(SeenEvents);
struct SinkProcessor {
    seen: SeenEvents,
    frame: u64,
    events: EventInput,
    out: AudioOutput,
}
impl Node<f64> for Sink {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        declaration.audio_input(ChannelMap::MONO);
        let events = declaration.event_input();
        let out = declaration.audio_output(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(SinkProcessor {
                seen: self.0.clone(),
                frame: 0,
                events,
                out,
            }),
        ))
    }
}
impl Processor<f64> for SinkProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let n = io.block_frames().get();
        {
            let mut seen = self.seen.lock().unwrap();
            for e in io.event_input(self.events).iter() {
                if seen.len() < seen.capacity() {
                    seen.push((
                        self.frame + e.offset.get() as u64,
                        u64::from(e.value.words()[0] & 0xffff),
                    ));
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
fn block_lengths(blocks: Blocks, mu: usize, total: usize) -> Vec<usize> {
    let mut rng = Rng(match blocks {
        Blocks::Random(seed) => seed | 1,
        Blocks::Fixed(_) => 1,
    });
    let mut plan = Vec::new();
    let mut done = 0;
    while done < total {
        let n = match blocks {
            Blocks::Fixed(n) => n,
            Blocks::Random(_) => 1 + (rng.next() >> 33) as usize % mu,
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
    let seen: SeenEvents = Arc::new(Mutex::new(Vec::with_capacity(1 << 14)));
    graph.add(key(1), source).unwrap();
    graph.add(key(2), Counter(1.0)).unwrap();
    graph.add(key(3), LatencyDelay(length)).unwrap();
    graph.add(key(4), Sink(seen.clone())).unwrap();
    for wire in [
        event_wire(&graph, 1, 4),
        audio_wire(&graph, 2, 3),
        audio_wire(&graph, 3, 4),
    ] {
        graph.connect(wire).unwrap();
    }
    let [sink_out] = declaration_of(&graph, 4).audio_outputs().indices().unwrap();
    add_speaker(&mut graph, 5, Port::new(key(4), sink_out));
    graph.commit().unwrap();
    render_blocks(&mut renderer, plan);
    let mut seen = seen.lock().unwrap().clone();
    seen.sort_unstable();
    Rendered {
        seen,
        refused: refused_events(&graph, 1),
        lost_line_events: graph.metrics().lost_line_events(),
        panicked: graph.node_metrics(key(1)).unwrap().has_panicked(),
    }
}

/// What a source of `pattern` emits at frames before `end - length`, each arriving `length` frames
/// later, as `(arrival, tag)`.
fn expected_arrivals(
    pattern: Pattern,
    kappa: usize,
    mu: usize,
    length: usize,
    end: usize,
) -> Vec<(u64, u64)> {
    let mut all = Vec::new();
    for t in 0..end as u64 {
        if t + (length as u64) < end as u64 {
            for _ in 0..pattern.events_at(t, kappa, mu) {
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
                    let plan = block_lengths(b, mu, end);
                    let got =
                        render_graph(Box::new(RateSource { kappa, pattern }), mu, length, &plan);
                    let context =
                        format!("mu {mu} kappa {kappa} length {length} {pattern:?} {b:?}");
                    assert_eq!(
                        got.seen,
                        expected_arrivals(pattern, kappa, mu, length, end),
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
                let plan = block_lengths(Blocks::Fixed(n), mu, end);
                let got = render_graph(Box::new(RateSource { kappa, pattern }), mu, length, &plan);
                let context = format!("length {length} phase {phase} block {n}");
                assert_eq!(got.refused, 0, "{context}");
                assert_eq!(got.lost_line_events, 0, "{context}");
                assert_eq!(
                    got.seen,
                    expected_arrivals(pattern, kappa, mu, length, end),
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
        Box::new(StartBursts {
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
        Box::new(StartBursts {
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
        Box::new(StartBursts {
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

    fn add(&mut self, number: u64, node: impl Node<f64> + 'static) {
        self.graph.add(key(number), node).unwrap();
    }

    fn event_wire(&mut self, from: u64, to: u64) {
        let wire = event_wire(&self.graph, from, to);
        self.graph.connect(wire).unwrap();
    }

    fn remove(&mut self, number: u64) {
        self.graph.remove(key(number)).unwrap();
    }

    fn unwire(&mut self, from: u64, to: u64) {
        let wire = event_wire(&self.graph, from, to);
        assert!(self.graph.disconnect(wire).unwrap());
    }

    /// An audio path of `length` frames to an output, so the graph aligns to `length` and an event
    /// recorder fed through a node of that latency reads the render's own frames.
    fn align(&mut self, length: usize) {
        self.add(900, Counter(1.0));
        self.add(901, LatencyDelay(length));
        let wire = audio_wire(&self.graph, 900, 901);
        self.graph.connect(wire).unwrap();
        let [out] = declaration_of(&self.graph, 901)
            .audio_outputs()
            .indices()
            .unwrap();
        add_speaker(&mut self.graph, 902, Port::new(key(901), out));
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

    fn refused_events(&self, node: u64) -> u64 {
        refused_events(&self.graph, node)
    }

    fn lost_line_events(&self) -> u64 {
        self.graph.metrics().lost_line_events()
    }
}

fn rate_of(graph: &Graph<f64>, node: u64) -> Rate {
    graph
        .topology()
        .event_rates(&Lifetimes::new())
        .source(source_of(graph, node))
        .unwrap()
}

/// The frame and word of every event a burst of `count` emits in block `block`, as `Burst` spreads
/// them.
fn burst_events(count: usize, block_frames: usize, block: u64) -> Vec<(u64, u32)> {
    (0..count)
        .map(|i| {
            (
                block * block_frames as u64 + (i * block_frames / count) as u64,
                note_on_word(30 + (i % 90) as u32, 1 + (i / 90) as u32 % 100),
            )
        })
        .collect()
}

fn sorted(mut events: Vec<(u64, u32)>) -> Vec<(u64, u32)> {
    events.sort();
    events
}

fn recorded_events(log: &EventLog) -> Vec<(u64, u32)> {
    log.lock().unwrap().clone()
}

/// A transposer (`b = 0`) after a source of rate 256, where a port that declared its own capacity
/// of 64 would cut the input to 64 events: every event arrives, each transposed, in every block,
/// and no push is refused.
#[test]
fn a_transposer_after_a_source_of_rate_256_loses_nothing() {
    let mut rig = Rig::new(64);
    let seen = event_log();
    rig.add(1, Burst(256));
    rig.add(2, Transpose(1));
    rig.add(3, Recorder(seen.clone()));
    rig.event_wire(1, 2);
    rig.event_wire(2, 3);
    rig.commit();
    assert_eq!(rig.rate(1), Rate::new(256));
    assert_eq!(
        rig.rate(2),
        Rate::new(256),
        "an in-place port with b = 0 has its input's rate"
    );
    rig.render(3);
    let want: Vec<(u64, u32)> = (0..3)
        .flat_map(|block| burst_events(256, 64, block))
        .map(|(frame, word)| (frame, word + (1 << 8)))
        .collect();
    assert_eq!(want.len(), 3 * 256);
    assert_eq!(recorded_events(&seen), want);
    assert_eq!((rig.refused_events(1), rig.refused_events(2)), (0, 0));
}

/// The same events with the transposer's input also read by a recorder: the events the recorder
/// reads are the source's, untouched, and the transposer's output is as large as its input.
#[test]
fn an_event_input_read_by_two_nodes_gives_each_every_event() {
    let mut rig = Rig::new(64);
    let (through, direct) = (event_log(), event_log());
    rig.add(1, Burst(256));
    rig.add(2, Transpose(1));
    rig.add(3, Recorder(through.clone()));
    rig.add(4, Recorder(direct.clone()));
    rig.event_wire(1, 2);
    rig.event_wire(2, 3);
    rig.event_wire(1, 4);
    rig.commit();
    rig.render(2);
    let plain: Vec<(u64, u32)> = (0..2).flat_map(|b| burst_events(256, 64, b)).collect();
    assert_eq!(recorded_events(&direct), plain);
    let shifted: Vec<(u64, u32)> = plain.iter().map(|&(f, w)| (f, w + (1 << 8))).collect();
    assert_eq!(recorded_events(&through), shifted);
    assert_eq!((rig.refused_events(1), rig.refused_events(2)), (0, 0));
}

/// A chord generator (factor 3, constant 0) after a source of rate `rate` has rate `3 * rate`, a delay after it is
/// sized from `3 * rate`, and every event arrives at its frame after the wait.
#[test]
fn a_chord_generator_after_a_source_of_rate_kappa_has_rate_3_kappa_and_its_delayed_wire_loses_nothing()
 {
    let (mu, kappa, wait) = (32usize, 6usize, 40usize);
    let mut rig = Rig::new(mu);
    let seen = event_log();
    rig.add(1, Burst(kappa));
    rig.add(2, Chord(3));
    rig.add(3, EventLatency(wait));
    rig.add(4, Recorder(seen.clone()));
    rig.align(wait);
    // The recorder hears the chord through a delay of `wait` frames, and through a node of that latency.
    rig.event_wire(1, 2);
    rig.event_wire(2, 4);
    rig.event_wire(2, 3);
    rig.event_wire(3, 4);
    rig.commit();
    assert_eq!(rig.rate(1), Rate::new(kappa as u64));
    assert_eq!(rig.rate(2), Rate::new(3 * kappa as u64));
    assert_eq!(rig.rate(3), Rate::new(3 * kappa as u64));
    let blocks = 5u64;
    rig.render(blocks as usize);
    let mut want = Vec::new();
    for block in 0..blocks {
        for (frame, word) in burst_events(kappa, mu, block) {
            for step in 0..3 {
                // Twice: from the delay and through the latency node.
                want.push((frame + wait as u64, word + step));
                want.push((frame + wait as u64, word + step));
            }
        }
    }
    want.retain(|&(frame, _)| frame < blocks * mu as u64);
    assert!(want.len() > 4 * kappa);
    assert_eq!(sorted(recorded_events(&seen)), sorted(want));
    assert_eq!(rig.refused_events(2), 0);
    assert_eq!(rig.lost_line_events(), 0);
}

/// A merger whose output rate is `in1 + in2` (`b = 0`, a term of `1 ×` for each input) after
/// sources of rates 5 and 7 has rate 12, a delay after it is sized from 12, and every event of both
/// sources arrives at its frame after the wait.
#[test]
fn a_merger_of_two_inputs_has_the_sum_of_their_rates_and_its_delayed_wire_loses_nothing() {
    let (mu, wait) = (32usize, 40usize);
    let mut rig = Rig::new(mu);
    let seen = event_log();
    rig.add(1, Burst(5));
    rig.add(2, Burst(7));
    rig.add(3, Merge);
    rig.add(4, EventLatency(wait));
    rig.add(5, Recorder(seen.clone()));
    rig.align(wait);
    let [first, second] = declaration_of(&rig.graph, 3)
        .event_inputs()
        .indices()
        .unwrap();
    for (from, to) in [(1, first), (2, second)] {
        let wire = Wire::event(source_of(&rig.graph, from), Port::new(key(3), to));
        rig.graph.connect(wire).unwrap();
    }
    rig.event_wire(3, 5);
    rig.event_wire(3, 4);
    rig.event_wire(4, 5);
    rig.commit();
    assert_eq!(rig.rate(1), Rate::new(5));
    assert_eq!(rig.rate(2), Rate::new(7));
    assert_eq!(rig.rate(3), Rate::new(12), "the output follows both inputs");
    assert_eq!(rig.rate(4), Rate::new(12));
    let blocks = 5u64;
    rig.render(blocks as usize);
    let mut want = Vec::new();
    for block in 0..blocks {
        for (frame, word) in burst_events(5, mu, block)
            .into_iter()
            .chain(burst_events(7, mu, block))
        {
            // Twice: from the delay and through the latency node.
            want.push((frame + wait as u64, word));
            want.push((frame + wait as u64, word));
        }
    }
    want.retain(|&(frame, _)| frame < blocks * mu as u64);
    assert!(want.len() > 2 * 12);
    assert_eq!(sorted(recorded_events(&seen)), sorted(want));
    assert_eq!((rig.refused_events(3), rig.refused_events(4)), (0, 0));
    assert_eq!(rig.lost_line_events(), 0);
}

/// Two sources of rates 5 and 7 into a chord of `a = 2` (input 12, output 24) into an in-place port
/// that adds 3 and also takes the first source directly (input 24 + 5 = 29, output 32); an unwired
/// chord has rate 0 and an unwired adder has rate `b` = 3.
#[test]
fn rates_propagate_through_a_chain_and_a_sum_to_the_hand_figures() {
    let mut rig = Rig::new(64);
    let seen = event_log();
    rig.add(1, Burst(5));
    rig.add(2, Burst(7));
    rig.add(3, Chord(2));
    rig.add(4, Adder(3));
    rig.add(5, Recorder(seen.clone()));
    rig.add(7, Chord(4));
    rig.add(8, Adder(3));
    rig.event_wire(1, 3);
    rig.event_wire(2, 3);
    rig.event_wire(3, 4);
    rig.event_wire(1, 4);
    rig.event_wire(4, 5);
    rig.commit();
    let graph = &rig.graph;
    let rates = graph.topology().event_rates(&Lifetimes::new());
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
    assert_eq!(recorded_events(&seen).len(), 2 * 29);
}

/// A node that pushes past the rate the graph computed for it is refused at the push, and the count
/// is the node's own.
#[test]
fn a_node_that_pushes_past_its_computed_rate_is_refused_at_the_push_and_counted_for_that_node() {
    let mut rig = Rig::new(64);
    let (from_greedy, from_overadd) = (event_log(), event_log());
    rig.add(1, Burst(4));
    rig.add(2, Greedy);
    rig.add(3, Recorder(from_greedy.clone()));
    rig.add(4, Overadd);
    rig.add(5, Recorder(from_overadd.clone()));
    rig.add(6, Chord(2));
    rig.add(7, Recorder(event_log()));
    rig.event_wire(1, 2);
    rig.event_wire(2, 3);
    rig.event_wire(1, 4);
    rig.event_wire(4, 5);
    rig.event_wire(1, 6);
    rig.event_wire(6, 7);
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
    assert_eq!(rig.refused_events(2), 4 * blocks);
    assert_eq!(recorded_events(&from_greedy).len(), 4 * blocks as usize);
    // The adder keeps the 4 it carried and one of its three extra events; two are refused in
    // every block.
    assert_eq!(rig.refused_events(4), 2 * blocks);
    assert_eq!(recorded_events(&from_overadd).len(), 5 * blocks as usize);
    // The honest nodes are refused nothing.
    assert_eq!((rig.refused_events(1), rig.refused_events(6)), (0, 0));
    assert!(!rig.graph.node_metrics(key(2)).unwrap().has_panicked());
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
    rig.event_wire(1, 2);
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
    let seen = event_log();
    rig.add(1, Burst(kappa));
    rig.add(2, Chord(3));
    rig.add(3, EventLatency(wait));
    rig.add(4, Recorder(seen.clone()));
    rig.add(5, Burst(kappa));
    rig.align(wait);
    rig.event_wire(1, 2);
    rig.event_wire(2, 4);
    rig.event_wire(2, 3);
    rig.event_wire(3, 4);
    rig.commit();
    let kappa_rate = kappa as u64;
    assert_eq!(rig.rate(2), Rate::new(3 * kappa_rate));
    rig.render(3);
    // The edit: a second source feeds the chord. The graph's rates follow it at once.
    rig.event_wire(5, 2);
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
        let mut sources = burst_events(kappa, mu, block);
        if block >= 3 {
            sources.extend(burst_events(kappa, mu, block));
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
    assert_eq!(sorted(recorded_events(&seen)), sorted(want));
    assert_eq!(rig.refused_events(2), 0);
    assert_eq!(rig.lost_line_events(), 0, "growing a rate loses nothing");
}

#[test]
fn an_edit_that_lowers_a_relative_rate_refuses_none_of_the_events_its_earlier_inputs_bring() {
    let (mu, kappa, wait) = (32usize, 6usize, 40usize);
    let mut rig = Rig::new(mu);
    let seen = event_log();
    rig.add(1, Burst(kappa));
    rig.add(2, Chord(3));
    rig.add(3, EventLatency(wait));
    rig.add(4, Recorder(seen.clone()));
    rig.add(5, Burst(kappa));
    rig.align(wait);
    rig.event_wire(1, 2);
    rig.event_wire(5, 2);
    rig.event_wire(2, 4);
    rig.event_wire(2, 3);
    rig.event_wire(3, 4);
    rig.commit();
    let kappa_rate = kappa as u64;
    assert_eq!(rig.rate(2), Rate::new(6 * kappa_rate));
    rig.render(3);
    // The edit: the second source leaves. The chord's window still holds the events it pushed for
    // both, and the latency node's for `wait` frames more.
    rig.unwire(5, 2);
    rig.commit();
    rig.render(5);
    // Blocks 0 to 2 had two sources, blocks 3 to 7 have one; each chord event is heard twice,
    // `wait` frames late.
    let blocks = 8u64;
    let mut want = Vec::new();
    for block in 0..blocks {
        let mut sources = burst_events(kappa, mu, block);
        if block < 3 {
            sources.extend(burst_events(kappa, mu, block));
        }
        for (frame, word) in sources {
            for step in 0..3 {
                want.push((frame + wait as u64, word + step));
                want.push((frame + wait as u64, word + step));
            }
        }
    }
    want.retain(|&(frame, _)| frame < blocks * mu as u64);
    assert_eq!(sorted(recorded_events(&seen)), sorted(want));
    assert_eq!(
        rig.refused_events(2),
        0,
        "the chord pushes what its earlier inputs brought"
    );
    assert_eq!(
        rig.refused_events(3),
        0,
        "the latency node pushes what it took in before the edit"
    );
    assert_eq!(rig.lost_line_events(), 0, "lowering a rate loses nothing");
}

// ---------------------------------------------------------------- wire lifetimes

/// The block of the wire-lifetime tests.
const LIFETIME_MAX_BLOCK: usize = 32;

/// A burst of 4 a block, node 1, into a recorder of the frames rendered, node 4, whose other input comes through an event
/// latency of `length` frames, node 3, that nothing feeds: the wire from 1 to 4 is `length` frames
/// long.
fn delayed_burst(length: usize) -> (Rig, EventLog) {
    let mut rig = Rig::new(LIFETIME_MAX_BLOCK);
    let seen = event_log();
    rig.add(1, Burst(4));
    rig.add(3, EventLatency(length));
    rig.add(4, RenderedRecorder(seen.clone(), 0));
    rig.event_wire(1, 4);
    rig.event_wire(3, 4);
    (rig, seen)
}

/// Replaces node 3 with an event latency of `length` frames: the wire from 1 to 4 becomes that
/// long.
fn relengthen(rig: &mut Rig, length: usize) {
    rig.remove(3);
    rig.add(3, EventLatency(length));
    rig.event_wire(3, 4);
}

/// The burst's events of `blocks`, each heard `length(block)` frames late, before frame `end`.
fn heard_late(
    blocks: core::ops::Range<u64>,
    length: impl Fn(u64) -> usize,
    end: u64,
) -> Vec<(u64, u32)> {
    let mut want: Vec<(u64, u32)> = blocks
        .flat_map(|block| {
            let late = length(block) as u64;
            burst_events(4, LIFETIME_MAX_BLOCK, block)
                .into_iter()
                .map(move |(frame, word)| (frame + late, word))
        })
        .collect();
    want.retain(|&(frame, _)| frame < end);
    sorted(want)
}

/// A wire made longer delivers each event once: those sent before the edit at the old length,
/// those after at the new one. One delay of the longer length over every event would deliver the
/// events of the 32 frames before the edit twice.
#[test]
fn a_wire_made_longer_delivers_each_event_once() {
    let (mut rig, seen) = delayed_burst(40);
    rig.commit();
    rig.render(4);
    relengthen(&mut rig, 72);
    rig.commit();
    rig.render(6);
    let end = 10 * LIFETIME_MAX_BLOCK as u64;
    let want = heard_late(0..10, |block| if block < 4 { 40 } else { 72 }, end);
    assert_eq!(sorted(recorded_events(&seen)), want);
    assert_eq!(rig.lost_line_events(), 0);
}

/// A wire made shorter delivers each event once: those sent before the edit still at the old
/// length. One delay of the shorter length would skip the events of the 32 frames before the edit.
#[test]
fn a_wire_made_shorter_delivers_each_event_once() {
    let (mut rig, seen) = delayed_burst(72);
    rig.commit();
    rig.render(4);
    relengthen(&mut rig, 40);
    rig.commit();
    rig.render(6);
    let end = 10 * LIFETIME_MAX_BLOCK as u64;
    let want = heard_late(0..10, |block| if block < 4 { 72 } else { 40 }, end);
    assert_eq!(sorted(recorded_events(&seen)), want);
    assert_eq!(rig.lost_line_events(), 0);
}

/// A wire connected to a line that holds older events delivers only the events sent after it was
/// connected, though another wire of the same length reads that line.
#[test]
fn a_new_wire_on_a_line_delivers_none_of_the_events_sent_before_it() {
    let (mut rig, first) = delayed_burst(40);
    rig.commit();
    rig.render(4);
    let second = event_log();
    rig.add(6, EventLatency(40));
    rig.add(
        7,
        RenderedRecorder(second.clone(), 4 * LIFETIME_MAX_BLOCK as u64),
    );
    rig.event_wire(1, 7);
    rig.event_wire(6, 7);
    rig.commit();
    rig.render(4);
    let end = 8 * LIFETIME_MAX_BLOCK as u64;
    assert_eq!(
        sorted(recorded_events(&first)),
        heard_late(0..8, |_| 40, end)
    );
    assert_eq!(
        sorted(recorded_events(&second)),
        heard_late(4..8, |_| 40, end)
    );
}

/// A disconnected wire still delivers what was sent over it before the edit.
#[test]
fn a_disconnected_wire_delivers_the_events_already_on_its_line() {
    let (mut rig, seen) = delayed_burst(40);
    rig.commit();
    rig.render(4);
    rig.unwire(1, 4);
    rig.commit();
    rig.render(4);
    assert_eq!(
        sorted(recorded_events(&seen)),
        heard_late(0..4, |_| 40, 8 * LIFETIME_MAX_BLOCK as u64)
    );
    assert_eq!(rig.lost_line_events(), 0);
}

/// A source removed and added again under its key is a new node on the same line: its sink hears
/// each event of both once.
#[test]
fn a_source_added_again_shares_its_line_and_each_event_is_heard_once() {
    let (mut rig, seen) = delayed_burst(40);
    rig.commit();
    rig.render(4);
    rig.remove(1);
    rig.add(1, Burst(4));
    rig.event_wire(1, 4);
    rig.commit();
    rig.render(4);
    assert_eq!(
        sorted(recorded_events(&seen)),
        heard_late(0..8, |_| 40, 8 * LIFETIME_MAX_BLOCK as u64)
    );
    assert_eq!(rig.lost_line_events(), 0);
}

/// A source and its sink both removed and added again, the source at a quarter of the rate and its
/// wire ten times longer: the line's list grows from 16 × 3 to 4 × 14 slots. The 20 events of the
/// last 40 frames before the edit, which no wire delivers any more, are not handed down, so the
/// new events, up to 52 at once over 400 frames, lose none.
#[test]
fn a_line_hands_down_only_the_events_a_wire_still_delivers() {
    let mut rig = Rig::new(LIFETIME_MAX_BLOCK);
    rig.add(1, Burst(16));
    rig.add(3, EventLatency(40));
    rig.add(4, RenderedRecorder(event_log(), 0));
    rig.event_wire(1, 4);
    rig.event_wire(3, 4);
    rig.commit();
    rig.render(4);
    for n in [1, 3, 4] {
        rig.remove(n);
    }
    let seen = event_log();
    rig.add(1, Burst(4));
    rig.add(3, EventLatency(400));
    rig.add(
        4,
        RenderedRecorder(seen.clone(), 4 * LIFETIME_MAX_BLOCK as u64),
    );
    rig.event_wire(1, 4);
    rig.event_wire(3, 4);
    rig.commit();
    rig.render(16);
    assert_eq!(
        sorted(recorded_events(&seen)),
        heard_late(4..20, |_| 400, 20 * LIFETIME_MAX_BLOCK as u64)
    );
    assert_eq!(rig.lost_line_events(), 0);
}

/// A wire from a burst, node 9, into a recorder, node 1, 40 frames long, is disconnected while a new
/// wire from the burst, 200 frames long, grows the burst's line. The recorder now comes before the
/// burst in the order, so the draining wire's delay runs before the line is fed in the block that
/// adopts the plan: it still reads every event the old list stored.
#[test]
fn a_draining_wires_delay_before_its_lines_feed_reads_the_grown_list_from_the_first_block() {
    let mut rig = Rig::new(LIFETIME_MAX_BLOCK);
    let (first, second) = (event_log(), event_log());
    rig.add(9, Burst(4));
    rig.add(5, EventLatency(40));
    rig.add(1, RenderedRecorder(first.clone(), 0));
    rig.event_wire(9, 1);
    rig.event_wire(5, 1);
    rig.commit();
    rig.render(4);
    rig.unwire(9, 1);
    rig.add(6, EventLatency(200));
    rig.add(
        3,
        RenderedRecorder(second.clone(), 4 * LIFETIME_MAX_BLOCK as u64),
    );
    rig.event_wire(9, 3);
    rig.event_wire(6, 3);
    rig.commit();
    rig.render(6);
    let end = 10 * LIFETIME_MAX_BLOCK as u64;
    assert_eq!(
        sorted(recorded_events(&first)),
        heard_late(0..4, |_| 40, end)
    );
    assert_eq!(
        sorted(recorded_events(&second)),
        heard_late(4..10, |_| 200, end)
    );
    assert_eq!(rig.lost_line_events(), 0);
}

/// A disconnected wire's sink removed and added again under its key a block later: the draining
/// wire goes with the node it ended at, and the new node hears none of its events.
#[test]
fn a_draining_wire_goes_with_its_sink() {
    let (mut rig, _) = delayed_burst(40);
    rig.commit();
    rig.render(4);
    rig.unwire(1, 4);
    rig.commit();
    rig.render(1);
    rig.remove(4);
    let seen = event_log();
    rig.add(
        4,
        RenderedRecorder(seen.clone(), 5 * LIFETIME_MAX_BLOCK as u64),
    );
    rig.event_wire(3, 4);
    rig.commit();
    rig.render(4);
    assert_eq!(recorded_events(&seen), []);
    assert_eq!(rig.lost_line_events(), 0);
}

// ---------------------------------------------------------------- the memory an edit takes

/// The largest block of the memory tests.
const MEMORY_MAX_BLOCK: usize = 128;

/// `count` counters, chain `i` through a gain and a latency node of `latency(i)` frames into one output. With
/// latencies `13 (i + 1)`, every chain but the longest waits for the longest and has a delay line of its own, read from
/// the output of its latency node.
fn add_chains(graph: &mut Graph<f64>, count: u64, latency: impl Fn(u64) -> usize) {
    graph.add_output(key(900), ChannelMap::MONO).unwrap();
    for i in 0..count {
        let c = 10 * (i + 1);
        graph.add(key(c), Counter(1.0 + i as f64)).unwrap();
        graph.add(key(c + 1), Gain(0.5)).unwrap();
        add_latency_node(graph, c + 2, latency(i));
        for wire in [audio_wire(graph, c, c + 1), audio_wire(graph, c + 1, c + 2)] {
            graph.connect(wire).unwrap();
        }
        wire_to_output(graph, c + 2);
    }
}

fn add_latency_node(graph: &mut Graph<f64>, number: u64, frames: usize) {
    graph.add(key(number), LatencyDelay(frames)).unwrap();
}

fn wire_to_output(graph: &mut Graph<f64>, from: u64) {
    let wire = audio_wire(graph, from, 900);
    graph.connect(wire).unwrap();
}

/// The latency of chain `i` of eight: `13 (i + 1)` frames, so the alignment is 104.
fn staggered(i: u64) -> usize {
    13 * (i as usize + 1)
}

/// Renders blocks until `frames` frames are fed, so every ring the swap linked to an older one has
/// let it go, and frees what the renderer let go of.
fn render_and_collect(graph: &mut Graph<f64>, renderer: &mut Renderer<f64>, frames: usize) {
    render_blocks(
        renderer,
        &vec![MEMORY_MAX_BLOCK; frames.div_ceil(MEMORY_MAX_BLOCK)],
    );
    graph.reclaim();
}

/// The bytes of one instance of eight chains: the memory of the same nodes with every latency node of 104 frames, which
/// has no delay line.
fn instance_bytes() -> usize {
    let (mut graph, mut renderer, _drain) = graph_f64(0, MEMORY_MAX_BLOCK);
    add_chains(&mut graph, 8, |_| 104);
    graph.commit().unwrap();
    render_and_collect(&mut graph, &mut renderer, 2 * MEMORY_MAX_BLOCK);
    graph.memory().allocated()
}

/// An edit that moves a line to a shorter length keeps its ring, so the commit takes the new
/// instance's values and no ring: what the memory holds beyond the old instance is one instance's
/// values, and once the old instance is freed it holds the old rings and nothing else.
#[test]
fn an_edit_takes_only_what_the_old_instance_cannot_give() {
    let (mut graph, mut renderer, _drain) = graph_f64(0, MEMORY_MAX_BLOCK);
    add_chains(&mut graph, 8, staggered);
    graph.commit().unwrap();
    render_and_collect(&mut graph, &mut renderer, 2 * MEMORY_MAX_BLOCK);
    let before = graph.memory().allocated();
    // The seven shorter chains wait `length` = 91, 78, 65, 52, 39, 26 and 13 frames for the longest. A ring holds `length + max_block` frames
    // (`max_block` = 128) of 8 B, rounded up to 64 B:
    // 219 × 8 = 1752 → 1792; 206 × 8 = 1648 → 1664; 193 × 8 = 1544 → 1600; 180 × 8 = 1440 → 1472;
    // 167 × 8 = 1336 → 1344; 154 × 8 = 1232 → 1280; 141 × 8 = 1128 → 1152. Together 10304 B.
    let rings = 10304;
    let instance = instance_bytes();
    assert_eq!(before, instance + rings);

    // The first chain's latency node becomes one of 26 frames: its line is 78 frames long instead
    // of 91, and the ring of 91 + 128 frames holds it. The alignment stays 104.
    graph.remove(key(12)).unwrap();
    add_latency_node(&mut graph, 12, 26);
    let wire = audio_wire(&graph, 11, 12);
    graph.connect(wire).unwrap();
    wire_to_output(&mut graph, 12);
    graph.commit().unwrap();
    let both = graph.memory().allocated();
    assert_eq!(
        both - before,
        instance,
        "the commit takes the values of a new instance and no ring"
    );
    render_and_collect(&mut graph, &mut renderer, 2 * MEMORY_MAX_BLOCK);
    assert_eq!(graph.memory().allocated(), before);
}

/// An edit that raises the alignment lengthens the wait of every shorter path, so every line has a
/// new length no ring of its own can hold: each takes a new ring, `length + max_block` frames, the old ones are
/// freed once the new ones no longer read them, and the memory holds the new rings and one instance.
#[test]
fn an_edit_that_raises_the_alignment_gives_every_line_a_new_ring() {
    let (mut graph, mut renderer, _drain) = graph_f64(0, MEMORY_MAX_BLOCK);
    add_chains(&mut graph, 8, staggered);
    graph.commit().unwrap();
    render_and_collect(&mut graph, &mut renderer, 2 * MEMORY_MAX_BLOCK);
    let before = graph.memory().allocated();
    let instance = instance_bytes();

    // The longest chain's latency node goes from 104 to 117 frames: the alignment is 117, and the
    // seven lines are 13 frames longer, `length` = 104, 91, 78, 65, 52, 39 and 26. With `max_block` = 128 and 8 B a frame:
    // 232 × 8 = 1856 → 1856; 219 × 8 = 1752 → 1792; 206 × 8 = 1648 → 1664; 193 × 8 = 1544 → 1600;
    // 180 × 8 = 1440 → 1472; 167 × 8 = 1336 → 1344; 154 × 8 = 1232 → 1280, each rounded up to 64 B.
    // Together 11008 B.
    let longer = 11008;
    graph.remove(key(82)).unwrap();
    add_latency_node(&mut graph, 82, 117);
    let wire = audio_wire(&graph, 81, 82);
    graph.connect(wire).unwrap();
    wire_to_output(&mut graph, 82);
    graph.commit().unwrap();
    assert_eq!(
        graph.memory().allocated() - before,
        instance + longer,
        "the commit takes a new instance and a ring for each line"
    );
    // The old rings stay while a delay of the new ones can reach the frames before the swap: up to
    // 104 + 128 = 232 frames past it, so through the second block and not the third.
    render_and_collect(&mut graph, &mut renderer, 3 * MEMORY_MAX_BLOCK);
    assert_eq!(graph.memory().allocated(), instance + longer);
}
