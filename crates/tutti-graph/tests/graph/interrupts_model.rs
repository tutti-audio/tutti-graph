//! `Commit::interrupts_sound` against a model: graphs and edits are drawn, and each is rendered
//! with the commit and without it. Where the answer is `false`, the commit takes no sound away.

use std::collections::BTreeMap;

use tutti_events::Timed;
use tutti_graph::port::{AudioSink, AudioSource, EventSink, EventSource};
use tutti_graph::{
    AudioInput, AudioOutput, ChannelMap, Declaration, EventOutput, FixedRate, Graph, Io, Node,
    NodeKey, Port, PrepareContext, PrepareError, Processor, Renderer, Samples, Wire,
};

use crate::nodes::{EventLatency, EventToAudio, LatencyDelay, tagged_note_on};
use crate::rig::{Rng, audio_sink, audio_source, event_sink, event_source, graph_f64, render_bits};

/// Audio that differs on every frame, up to frame `until`, then silence.
struct Dense {
    id: u64,
    until: u64,
}
struct DenseProcessor(u64, u64, u64, AudioOutput);
impl Node<f64> for Dense {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut d = Declaration::new();
        let out = d.audio_output(ChannelMap::MONO);
        d.event_input();
        Ok((d, Box::new(DenseProcessor(self.id, self.until, 0, out))))
    }
}
impl Processor<f64> for DenseProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let (_, mut outputs) = io.audio();
        for y in outputs.get_mut(self.3).plane_mut(0) {
            *y = if self.2 < self.1 {
                1.0 + ((self.0 * 7919 + self.2 * 104_729) % 1000) as f64 / 1000.0
            } else {
                0.0
            };
            self.2 += 1;
        }
    }
}

/// One event in each block before frame `until`.
struct Events {
    until: u64,
}
struct EventsProcessor(u64, u64, u32, EventOutput);
impl Node<f64> for Events {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut d = Declaration::new();
        let out = d.event_output(FixedRate::new(8).unwrap());
        Ok((d, Box::new(EventsProcessor(self.until, 0, 0, out))))
    }
}
impl Processor<f64> for EventsProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let frames = io.block_frames().get();
        self.2 += 1;
        if self.1 < self.0 && frames > 5 {
            let _ = io.event_output(self.3).push(Timed {
                offset: Samples::new(5),
                value: tagged_note_on(self.2),
            });
        }
        self.1 += frames as u64;
    }
}

/// Passes audio on; has an event input that it does not read.
struct Both;
struct BothProcessor(AudioInput, AudioOutput);
impl Node<f64> for Both {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut d = Declaration::new();
        let input = d.audio_input(ChannelMap::MONO);
        let output = d.audio_output(ChannelMap::MONO);
        d.event_input();
        Ok((d, Box::new(BothProcessor(input, output))))
    }
}
impl Processor<f64> for BothProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut block = io.audio_block(self.0, self.1);
        let (input, mut out) = block.split();
        out.plane_mut(0).copy_from_slice(input.plane(0));
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Dense,
    Delay(usize),
    Both,
    Events,
    EventDelay(usize),
    ToAudio,
}

#[derive(Clone, Debug)]
enum Edit {
    Add(u64, Kind),
    AddOutput(u64),
    Remove(u64),
    Connect(u64, u64, bool),
    Disconnect(u64, u64, bool),
    ReAdd(u64, Kind, Vec<(u64, u64, bool)>),
}

#[derive(Clone)]
struct Spec {
    nodes: BTreeMap<u64, Kind>,
    rank: BTreeMap<u64, u64>,
    outputs: Vec<u64>,
    /// (from, to, is_event)
    wires: Vec<(u64, u64, bool)>,
}

impl Spec {
    fn audio_out(k: Kind) -> bool {
        matches!(k, Kind::Dense | Kind::Delay(_) | Kind::Both | Kind::ToAudio)
    }
    fn audio_in(&self, key: u64) -> bool {
        self.outputs.contains(&key)
            || matches!(self.nodes.get(&key), Some(Kind::Delay(_) | Kind::Both))
    }
    fn event_out(k: Kind) -> bool {
        matches!(k, Kind::Events | Kind::EventDelay(_))
    }
    fn event_in(k: Kind) -> bool {
        matches!(k, Kind::Both | Kind::EventDelay(_) | Kind::ToAudio)
    }
    fn can(&self, from: u64, to: u64, is_event: bool) -> bool {
        let Some(&a) = self.nodes.get(&from) else {
            return false;
        };
        if self.rank.get(&from) >= self.rank.get(&to) || self.wires.contains(&(from, to, is_event))
        {
            return false;
        }
        if is_event {
            Self::event_out(a) && self.nodes.get(&to).is_some_and(|&b| Self::event_in(b))
        } else {
            Self::audio_out(a) && self.audio_in(to)
        }
    }
    fn draw_kind(rng: &mut Rng) -> Kind {
        let l = [0, 1, 5, 16, 33, 64, 100][rng.below(7) as usize];
        match rng.below(12) {
            0 | 1 => Kind::Dense,
            2..=5 => Kind::Delay(l.max(1)),
            6 | 7 => Kind::Both,
            8 => Kind::Events,
            9 | 10 => Kind::EventDelay(l),
            _ => Kind::ToAudio,
        }
    }
    fn draw_wire(&self, rng: &mut Rng) -> Option<(u64, u64, bool)> {
        let all: Vec<u64> = self
            .nodes
            .keys()
            .copied()
            .chain(self.outputs.iter().copied())
            .collect();
        for _ in 0..40 {
            let w = (
                all[rng.below(all.len() as u64) as usize],
                all[rng.below(all.len() as u64) as usize],
                rng.below(3) == 0,
            );
            if self.can(w.0, w.1, w.2) {
                return Some(w);
            }
        }
        None
    }
}

fn add(graph: &mut Graph<f64>, key: u64, kind: Kind, until: u64) {
    let node: Box<dyn Node<f64>> = match kind {
        Kind::Dense => Box::new(Dense { id: key, until }),
        Kind::Delay(l) => Box::new(LatencyDelay(l)),
        Kind::Both => Box::new(Both),
        Kind::Events => Box::new(Events { until }),
        Kind::EventDelay(l) => Box::new(EventLatency(l)),
        Kind::ToAudio => Box::new(EventToAudio),
    };
    graph.add(NodeKey::new(key), node).unwrap();
}

fn wire(graph: &Graph<f64>, (from, to, is_event): (u64, u64, bool)) -> Wire {
    let (f, t) = (NodeKey::new(from), NodeKey::new(to));
    let (df, dt) = (
        graph.topology().declaration(f).unwrap(),
        graph.topology().declaration(t).unwrap(),
    );
    if is_event {
        let s: Port<EventSource> = event_source(f, df);
        let d: Port<EventSink> = event_sink(t, dt);
        Wire::event(s, d)
    } else {
        let s: Port<AudioSource> = audio_source(f, df);
        let d: Port<AudioSink> = audio_sink(t, dt);
        Wire::audio(s, d)
    }
}

fn build(spec: &Spec, until: u64) -> (Graph<f64>, Renderer<f64>) {
    let (mut graph, renderer, _log) = graph_f64(0, 16);
    for (&key, &kind) in &spec.nodes {
        add(&mut graph, key, kind, until)
    }
    for &o in &spec.outputs {
        graph.add_output(NodeKey::new(o), ChannelMap::MONO).unwrap();
    }
    for &w in &spec.wires {
        graph.connect(wire(&graph, w)).unwrap();
    }
    (graph, renderer)
}

fn draw_spec(rng: &mut Rng) -> Spec {
    let mut spec = Spec {
        nodes: BTreeMap::new(),
        rank: BTreeMap::new(),
        outputs: vec![],
        wires: vec![],
    };
    let n = 3 + rng.below(9);
    for key in 1..=n {
        let kind = match key {
            1 => Kind::Dense,
            2 => Kind::Events,
            _ => Spec::draw_kind(rng),
        };
        spec.nodes.insert(key, kind);
        spec.rank.insert(key, key * 1000);
    }
    for o in 0..1 + rng.below(3) {
        spec.outputs.push(1000 + o);
        spec.rank.insert(1000 + o, u64::MAX);
    }
    for _ in 0..n * 3 {
        if let Some(w) = spec.draw_wire(rng) {
            spec.wires.push(w)
        }
    }
    spec
}

/// Draws an edit, and does it to `spec`.
fn draw_edit(spec: &mut Spec, rng: &mut Rng, next: &mut u64) -> Vec<Edit> {
    let keys: Vec<u64> = spec.nodes.keys().copied().collect();
    let pick = |rng: &mut Rng| {
        keys.get(rng.below(keys.len().max(1) as u64) as usize)
            .copied()
    };
    match rng.below(10) {
        0 | 1 => {
            let key = *next;
            *next += 1;
            let kind = Spec::draw_kind(rng);
            spec.nodes.insert(key, kind);
            spec.rank.insert(key, 500 + rng.below(12_000));
            let mut edits = vec![Edit::Add(key, kind)];
            for _ in 0..30 {
                if let Some(w) = spec.draw_wire(rng)
                    && (w.0 == key || w.1 == key)
                {
                    spec.wires.push(w);
                    edits.push(Edit::Connect(w.0, w.1, w.2));
                }
            }
            edits
        }
        2 => {
            let o = 2000 + *next;
            *next += 1;
            spec.outputs.push(o);
            spec.rank.insert(o, u64::MAX);
            let mut edits = vec![Edit::AddOutput(o)];
            // Beside another output: a source that one of them reads, delayed or not.
            let heard: Vec<u64> = spec
                .wires
                .iter()
                .filter(|w| !w.2 && spec.outputs.contains(&w.1))
                .map(|w| w.0)
                .collect();
            if !heard.is_empty() && rng.below(4) != 0 {
                let from = heard[rng.below(heard.len() as u64) as usize];
                spec.wires.push((from, o, false));
                edits.push(Edit::Connect(from, o, false));
            }
            edits
        }
        3 => {
            let Some(key) = pick(rng) else { return vec![] };
            spec.nodes.remove(&key);
            spec.wires.retain(|w| w.0 != key && w.1 != key);
            vec![Edit::Remove(key)]
        }
        4 | 5 => {
            let Some(w) = spec.draw_wire(rng) else {
                return vec![];
            };
            spec.wires.push(w);
            vec![Edit::Connect(w.0, w.1, w.2)]
        }
        6 => {
            let Some(key) = pick(rng) else { return vec![] };
            let mut kind = spec.nodes[&key];
            if let Kind::Delay(_) = kind {
                kind = Kind::Delay([1, 5, 33, 100][rng.below(4) as usize])
            }
            spec.nodes.insert(key, kind);
            let wires: Vec<_> = spec
                .wires
                .iter()
                .copied()
                .filter(|w| w.0 == key || w.1 == key)
                .collect();
            vec![Edit::ReAdd(key, kind, wires)]
        }
        _ => {
            if spec.wires.is_empty() {
                return vec![];
            }
            // Event wires as often as audio ones.
            let want_event = rng.below(2) == 0;
            let some: Vec<usize> = (0..spec.wires.len())
                .filter(|&i| spec.wires[i].2 == want_event)
                .collect();
            if some.is_empty() {
                return vec![];
            }
            let w = spec
                .wires
                .remove(some[rng.below(some.len() as u64) as usize]);
            vec![Edit::Disconnect(w.0, w.1, w.2)]
        }
    }
}

/// Does `edit` to `graph`.
fn apply(graph: &mut Graph<f64>, edit: &Edit, until: u64) {
    match edit {
        Edit::Add(key, kind) => add(graph, *key, *kind, until),
        Edit::AddOutput(o) => drop(
            graph
                .add_output(NodeKey::new(*o), ChannelMap::MONO)
                .unwrap(),
        ),
        Edit::Remove(key) => graph.remove(NodeKey::new(*key)).unwrap(),
        Edit::Connect(a, b, e) => {
            let w = wire(graph, (*a, *b, *e));
            graph.connect(w).unwrap()
        }
        Edit::Disconnect(a, b, e) => {
            let w = wire(graph, (*a, *b, *e));
            assert!(graph.disconnect(w).unwrap())
        }
        Edit::ReAdd(key, kind, wires) => {
            graph.remove(NodeKey::new(*key)).unwrap();
            add(graph, *key, *kind, until);
            for &w in wires {
                let w = wire(graph, w);
                graph.connect(w).unwrap();
            }
        }
    }
}

type Heard = BTreeMap<u64, Vec<f64>>;

fn render(renderer: &mut Renderer<f64>, blocks: u64, heard: &mut Heard, at: &mut usize) {
    for _ in 0..blocks {
        for (o, bits) in render_bits(renderer, 16) {
            let line = heard.entry(o).or_default();
            line.resize(*at, 0.0);
            line.extend(bits.into_iter().map(f64::from_bits));
        }
        *at += 16;
    }
}

fn spec(nodes: &[(u64, Kind)], outputs: &[u64], wires: &[(u64, u64, bool)]) -> Spec {
    let mut rank: BTreeMap<u64, u64> = nodes.iter().map(|n| (n.0, n.0 * 1000)).collect();
    rank.extend(outputs.iter().map(|&o| (o, u64::MAX)));
    Spec {
        nodes: nodes.iter().copied().collect(),
        rank,
        outputs: outputs.to_vec(),
        wires: wires.to_vec(),
    }
}

/// Renders `base` for `warm` blocks, then on for `blocks` more after each edit of `commits`.
/// Returns what was heard, and whether a commit of a graph that the renderer took said that it
/// interrupts sound.
fn run(base: &Spec, warm: u64, commits: &[(Vec<Edit>, u64)], edit: bool) -> (Heard, bool) {
    let until = warm * 16;
    let (mut graph, mut renderer) = build(base, until);
    let mut last = graph.commit().unwrap().generation;
    let (mut heard, mut at) = (Heard::new(), 0);
    render(&mut renderer, warm, &mut heard, &mut at);
    // The answer for the graph on its way to the renderer.
    let (mut pending, mut answer) = (false, false);
    for (edits, blocks) in commits {
        if edit {
            for e in edits {
                apply(&mut graph, e, until);
            }
            let commit = graph.commit().unwrap();
            if commit.generation != last {
                pending = commit.interrupts_sound;
            }
            last = commit.generation;
            if *blocks > 0 {
                answer |= pending;
                pending = false;
            }
        }
        render(&mut renderer, *blocks, &mut heard, &mut at);
    }
    (heard, answer)
}

/// Returns whether an output of `base` lacks, on some frame after the warm up, sound that it has
/// without the edits, and what the commits answered. The sources are silent after the warm up, so
/// all that is compared was fed in before the first commit.
fn loses_sound(base: &Spec, warm: u64, commits: &[(Vec<Edit>, u64)]) -> (bool, bool) {
    let (control, _) = run(base, warm, commits, false);
    let (test, answer) = run(base, warm, commits, true);
    let is_lost = base.outputs.iter().any(|output| {
        let with = test.get(output);
        let without = control.get(output).into_iter().flatten().enumerate();
        without.skip(warm as usize * 16).any(|(frame, &sample)| {
            let heard = with.and_then(|line| line.get(frame));
            heard.copied().unwrap_or(0.0) < sample - 1e-9
        })
    });
    (is_lost, answer)
}

/// The number of graphs drawn. `SEEDS` sets another, for a long run.
const DRAWS: u64 = 1_000;

#[test]
fn a_commit_that_says_false_takes_no_sound_away() {
    let draws = std::env::var("SEEDS").ok().and_then(|s| s.parse().ok());
    let mut answered_false = 0;
    let mut wrong = Vec::new();
    for seed in 1..=draws.unwrap_or(DRAWS) {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        for _ in 0..5 {
            rng.next();
        }
        let base = draw_spec(&mut rng);
        let warm = 1 + rng.below(25);
        let mut spec = base.clone();
        let mut next = 100;
        let count = 1 + rng.below(3);
        let commits: Vec<(Vec<Edit>, u64)> = (0..count)
            .map(|i| {
                let edits = (0..1 + rng.below(2))
                    .flat_map(|_| draw_edit(&mut spec, &mut rng, &mut next))
                    .collect();
                let blocks = if i + 1 == count {
                    60
                } else {
                    [0, 0, 1, 3, 8][rng.below(5) as usize]
                };
                (edits, blocks)
            })
            .collect();
        let (is_lost, answer) = loses_sound(&base, warm, &commits);
        answered_false += u64::from(!answer);
        if is_lost && !answer {
            wrong.push(seed);
        }
    }
    assert!(wrong.is_empty(), "wrong for the draws {wrong:?}");
    // Else the check above says little.
    assert!(
        answered_false > draws.unwrap_or(DRAWS) / 10,
        "{answered_false}"
    );
}

/// Asserts that `edit` takes sound away, and that its commit says so.
fn assert_interrupts(base: &Spec, edit: Edit) {
    let (is_lost, answer) = loses_sound(base, 10, &[(vec![edit], 40)]);
    assert!(is_lost, "the case takes no sound away");
    assert!(answer);
}

#[test]
fn a_removed_event_wire_that_shortens_a_delay_interrupts() {
    use Kind::{Dense, EventDelay, Events, ToAudio};
    let nodes = [(1, Dense), (2, Events), (3, EventDelay(64)), (4, ToAudio)];
    let wires = [
        (1, 1000, false),
        (2, 3, true),
        (3, 4, true),
        (4, 1000, false),
    ];
    let base = spec(&nodes, &[1000], &wires);
    assert_interrupts(&base, Edit::Disconnect(3, 4, true));
}

/// Events that the source of the wire has not sent yet, as they are in a delay line before it,
/// never reach the sink. No delay changes here.
#[test]
fn a_removed_event_wire_behind_a_delay_interrupts() {
    use Kind::{EventDelay, Events, ToAudio};
    let nodes = [
        (1, Events),
        (2, EventDelay(64)),
        (3, EventDelay(0)),
        (4, ToAudio),
        (5, EventDelay(64)),
    ];
    let wires = [
        (1, 2, true),
        (2, 3, true),
        (3, 4, true),
        (1, 5, true),
        (5, 4, true),
        (4, 1000, false),
    ];
    let base = spec(&nodes, &[1000], &wires);
    assert_interrupts(&base, Edit::Disconnect(3, 4, true));
}

/// An addition alone can shorten a delay: the source of the delayed wire, or the only source of the
/// delayed output, gets a late input of its own. Its reader jumps over what is in the line.
#[test]
fn a_delay_shortened_by_an_addition_interrupts() {
    use Kind::{Delay, Dense, EventDelay, Events};
    let nodes = [
        (1, Dense),
        (2, Events),
        (3, Dense),
        (4, Delay(100)),
        (5, EventDelay(50)),
    ];
    // Node 1 into the output of node 4: the delay is that of a wire. Into its own: of an output.
    for output in [1000, 1001] {
        let wires = [
            (1, output, false),
            (3, 4, false),
            (4, 1000, false),
            (2, 5, true),
        ];
        let base = spec(&nodes, &[1000, 1001], &wires);
        assert_interrupts(&base, Edit::Connect(5, 1, true));
    }
}
