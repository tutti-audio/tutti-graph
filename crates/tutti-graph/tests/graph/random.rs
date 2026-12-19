//! Random graphs with a fixed seed and an inline generator: the figure every output renders and the
//! events every recorder sees do not depend on the number of threads.

use crate::nodes::{
    Chord, Counter, EventList, Gain, KeepFrom, LatencyDelay, Log, MutGain, Recorder, Transpose,
    log, note,
};
use crate::rig::graph_f64;
use std::collections::BTreeMap;
use tutti_graph::{AllocError, BuildError, CommitError, MaxBlock, RenderConfig, SampleRate};
use tutti_graph::{
    AudioSink, AudioSource, ChannelMap, Declaration, EventSink, EventSource, Graph, Node, NodeKey,
    Port, Renderer, Samples, Wire,
};

const WORKERS: [usize; 4] = [0, 1, 3, 7];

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

/// The port an audio wire leaves `key` by: its output, or its in-place port.
fn audio_source(key: NodeKey, declaration: &Declaration) -> Port<AudioSource> {
    match declaration.audio_outputs().indices::<1>() {
        Ok([out]) => Port::new(key, out.into()),
        Err(_) => {
            let [port] = declaration.audio_muts().indices().unwrap();
            Port::new(key, port.into())
        }
    }
}

/// The port an audio wire enters `key` by: its input, or its in-place port.
fn audio_sink(key: NodeKey, declaration: &Declaration) -> Port<AudioSink> {
    match declaration.audio_inputs().indices::<1>() {
        Ok([input]) => Port::new(key, input.into()),
        Err(_) => {
            let [port] = declaration.audio_muts().indices().unwrap();
            Port::new(key, port.into())
        }
    }
}

/// The port an event wire leaves `key` by: its output, or its in-place port.
fn event_source(key: NodeKey, declaration: &Declaration) -> Port<EventSource> {
    match declaration.event_outputs().indices::<1>() {
        Ok([out]) => Port::new(key, out.into()),
        Err(_) => {
            let [port] = declaration.event_muts().indices().unwrap();
            Port::new(key, port.into())
        }
    }
}

/// The port an event wire enters `key` by: its input, or its in-place port.
fn event_sink(key: NodeKey, declaration: &Declaration) -> Port<EventSink> {
    match declaration.event_inputs().indices::<1>() {
        Ok([input]) => Port::new(key, input.into()),
        Err(_) => {
            let [port] = declaration.event_muts().indices().unwrap();
            Port::new(key, port.into())
        }
    }
}

// ------------------------------------------------------------------ random audio graphs

#[derive(Clone)]
enum Kind {
    Counter(f64),
    Gain(f64),
    Latency(usize),
    /// An in-place gain: an `AudioMut` port.
    MutGain(f64),
}

struct Spec {
    kinds: BTreeMap<u64, Kind>,
    /// A node's or an output's key, and the keys of its sources.
    sources: BTreeMap<u64, Vec<u64>>,
    outputs: Vec<u64>,
}

fn random_spec(seed: u64) -> Spec {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let n = 3 + rng.below(30);
    let mut kinds = BTreeMap::new();
    let mut sources = BTreeMap::new();
    for key in 1..=n {
        if key == 1 || rng.below(5) == 0 {
            kinds.insert(key, Kind::Counter([1.0, 2.0, 4.0][rng.below(3) as usize]));
            sources.insert(key, vec![]);
        } else {
            let kind = match rng.below(4) {
                0 => Kind::Gain([1.0, 2.0, 0.5][rng.below(3) as usize]),
                1 => Kind::MutGain([1.0, 2.0, 0.5][rng.below(3) as usize]),
                2 => Kind::MutGain([4.0, 0.25][rng.below(2) as usize]),
                _ => Kind::Latency(1 + rng.below(200) as usize),
            };
            kinds.insert(key, kind);
            // A node is wired only to earlier keys, so the graph has no cycle.
            let count = 1 + rng.below(3);
            let mut s: Vec<u64> = (0..count).map(|_| 1 + rng.below(key - 1)).collect();
            s.sort_unstable();
            s.dedup();
            sources.insert(key, s);
        }
    }
    let mut outputs = Vec::new();
    for o in 0..1 + rng.below(3) {
        let key = 1000 + o;
        let count = rng.below(4);
        let mut s: Vec<u64> = (0..count).map(|_| 1 + rng.below(n)).collect();
        s.sort_unstable();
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

/// A committed graph of `spec` with `workers` workers, its renderer and its latency.
fn build(spec: &Spec, workers: usize) -> (Graph<f64>, Renderer<f64>, i64) {
    let (mut graph, renderer, _log) = graph_f64(workers, 128);
    let mut declarations = BTreeMap::new();
    for (key, kind) in &spec.kinds {
        let node: Box<dyn Node<f64>> = match kind {
            Kind::Counter(s) => Box::new(Counter(*s)),
            Kind::Gain(g) => Box::new(Gain(*g)),
            Kind::Latency(l) => Box::new(LatencyDelay(*l)),
            Kind::MutGain(g) => Box::new(MutGain(*g)),
        };
        let declaration = graph.add(NodeKey::new(*key), node).unwrap();
        declarations.insert(*key, declaration);
    }
    let mut outputs = BTreeMap::new();
    for key in &spec.outputs {
        let port = graph
            .add_output(NodeKey::new(*key), ChannelMap::MONO)
            .unwrap();
        outputs.insert(*key, port);
    }
    for (to, from_keys) in &spec.sources {
        for from in from_keys {
            let source = audio_source(NodeKey::new(*from), &declarations[from]);
            let wire = match outputs.get(to) {
                Some(port) => Wire::audio(source, *port),
                None => Wire::audio(source, audio_sink(NodeKey::new(*to), &declarations[to])),
            };
            graph.connect(wire).unwrap();
        }
    }
    graph.commit().unwrap();
    let latency = graph.latency().get().get() as i64;
    (graph, renderer, latency)
}

/// The signal of node `n` as a function of source time: a latency node is the identity in source time.
fn ideal(spec: &Spec, n: u64, tau: i64) -> f64 {
    if tau < 0 {
        return 0.0;
    }
    let sum = || {
        spec.sources[&n]
            .iter()
            .map(|s| ideal(spec, *s, tau))
            .sum::<f64>()
    };
    match spec.kinds.get(&n) {
        Some(Kind::Counter(s)) => s * (tau as f64 + 1.0),
        Some(Kind::Gain(g) | Kind::MutGain(g)) => g * sum(),
        Some(Kind::Latency(_)) | None => sum(),
    }
}

#[test]
fn random_graphs_render_the_analytic_figure_on_any_thread_count() {
    for seed in 1..=120u64 {
        let spec = random_spec(seed);
        let mut sizes = Vec::new();
        let mut rng = Rng(seed + 77);
        let mut total = 0;
        while total < 700 {
            let n = [1usize, 2, 17, 64, 128, 100][rng.below(6) as usize];
            sizes.push(n);
            total += n;
        }
        let mut results: Vec<Vec<Vec<u64>>> = Vec::new();
        for workers in WORKERS {
            let (_graph, mut renderer, latency) = build(&spec, workers);
            let mut per_output: BTreeMap<u64, Vec<f64>> = BTreeMap::new();
            for &n in &sizes {
                renderer.render(Samples::new(n), |_, key, planes| {
                    per_output
                        .entry(key.get())
                        .or_default()
                        .extend_from_slice(planes.plane(0));
                });
            }
            for (key, got) in &per_output {
                for (t, v) in got.iter().enumerate() {
                    let want = ideal(&spec, *key, t as i64 - latency);
                    assert_eq!(
                        *v, want,
                        "seed {seed}, output {key}, frame {t}, latency {latency}"
                    );
                }
            }
            results.push(
                per_output
                    .values()
                    .map(|v| v.iter().map(|x| x.to_bits()).collect())
                    .collect(),
            );
        }
        for (result, workers) in results.iter().zip(WORKERS).skip(1) {
            assert_eq!(
                &results[0], result,
                "seed {seed}: 0 workers against {workers}"
            );
        }
    }
}

// ------------------------------------------------------------------ random event graphs with in-place nodes

#[derive(Clone)]
enum EventKind {
    List(Vec<(usize, u32)>),
    Transpose(i32),
    Keep(u32),
    /// An ordinary node whose output rate is this many times its input's.
    Chord(u32),
}

struct EventSpec {
    kinds: BTreeMap<u64, EventKind>,
    /// A node's key, and the keys of its sources.
    sources: BTreeMap<u64, Vec<u64>>,
    /// The keys of the recorders: each has a source list and no kind.
    recorders: Vec<u64>,
}

fn random_event_spec(seed: u64) -> EventSpec {
    let mut rng = Rng(seed.wrapping_mul(0xD1B5_4A32_D192_ED03) | 1);
    let n = 3 + rng.below(20);
    let mut kinds = BTreeMap::new();
    let mut sources = BTreeMap::new();
    for key in 1..=n {
        if key == 1 || rng.below(4) == 0 {
            let mut list: Vec<(usize, u32)> = (0..1 + rng.below(5))
                .map(|_| {
                    (
                        rng.below(64) as usize,
                        note(20 + rng.below(80) as u32, 1 + rng.below(100) as u32),
                    )
                })
                .collect();
            list.sort_by_key(|&(offset, _)| offset);
            kinds.insert(key, EventKind::List(list));
            sources.insert(key, vec![]);
        } else {
            let kind = match rng.below(5) {
                0 | 1 => EventKind::Transpose(1 + rng.below(3) as i32),
                2 | 3 => EventKind::Keep([30, 60, 100][rng.below(3) as usize]),
                _ => EventKind::Chord(1 + rng.below(3) as u32),
            };
            kinds.insert(key, kind);
            let count = 1 + rng.below(3);
            let mut s: Vec<u64> = (0..count).map(|_| 1 + rng.below(key - 1)).collect();
            s.sort_unstable();
            s.dedup();
            sources.insert(key, s);
        }
    }
    let mut recorders = Vec::new();
    for r in 0..1 + rng.below(3) {
        let key = 1000 + r;
        let mut s: Vec<u64> = (0..1 + rng.below(3)).map(|_| 1 + rng.below(n)).collect();
        s.sort_unstable();
        s.dedup();
        sources.insert(key, s);
        recorders.push(key);
    }
    EventSpec {
        kinds,
        sources,
        recorders,
    }
}

/// The events of node `n` in one block of 64 frames: the stable merge of its sources by offset, then its edit. Nothing is
/// cut: a port's buffer is sized from the wiring to hold what its sources send.
fn event_model(spec: &EventSpec, n: u64) -> Vec<(usize, u32)> {
    let merged = || {
        let mut all: Vec<(usize, u32)> = spec.sources[&n]
            .iter()
            .flat_map(|source| event_model(spec, *source))
            .collect();
        all.sort_by_key(|&(offset, _)| offset);
        all
    };
    match spec.kinds.get(&n) {
        Some(EventKind::List(list)) => list.clone(),
        Some(EventKind::Transpose(semitones)) => merged()
            .into_iter()
            .map(|(offset, word)| {
                (
                    offset,
                    (i64::from(word) + (i64::from(*semitones) << 8)) as u32,
                )
            })
            .collect(),
        Some(EventKind::Keep(min)) => merged()
            .into_iter()
            .filter(|&(_, word)| (word >> 8) & 0xff >= *min)
            .collect(),
        Some(EventKind::Chord(copies)) => merged()
            .into_iter()
            .flat_map(|(offset, word)| {
                (0..*copies).map(move |step| (offset, word.wrapping_add(step)))
            })
            .collect(),
        None => merged(),
    }
}

/// A committed event graph of `spec` with `workers` workers, its renderer and the log of each recorder.
fn build_events(
    spec: &EventSpec,
    workers: usize,
) -> (Graph<f64>, Renderer<f64>, BTreeMap<u64, Log>) {
    let (mut graph, renderer, _log) = graph_f64(workers, 64);
    let mut declarations = BTreeMap::new();
    for (key, kind) in &spec.kinds {
        let node: Box<dyn Node<f64>> = match kind {
            EventKind::List(list) => Box::new(EventList(list.clone())),
            EventKind::Transpose(n) => Box::new(Transpose(*n)),
            EventKind::Keep(min) => Box::new(KeepFrom(*min)),
            EventKind::Chord(copies) => Box::new(Chord(*copies)),
        };
        let declaration = graph.add(NodeKey::new(*key), node).unwrap();
        declarations.insert(*key, declaration);
    }
    let mut logs = BTreeMap::new();
    for key in &spec.recorders {
        let recorded = log();
        logs.insert(*key, recorded.clone());
        let declaration = graph
            .add(NodeKey::new(*key), Box::new(Recorder(recorded)))
            .unwrap();
        declarations.insert(*key, declaration);
    }
    for (to, from_keys) in &spec.sources {
        for from in from_keys {
            graph
                .connect(Wire::event(
                    event_source(NodeKey::new(*from), &declarations[from]),
                    event_sink(NodeKey::new(*to), &declarations[to]),
                ))
                .unwrap();
        }
    }
    graph.commit().unwrap();
    (graph, renderer, logs)
}

/// Whether an in-place node of `spec` takes events from a node another node also takes events from: the
/// graph then copies, because an in-place port edits its buffer.
fn has_shared_edit(spec: &EventSpec) -> bool {
    spec.sources.iter().any(|(to, from_keys)| {
        matches!(
            spec.kinds.get(to),
            Some(EventKind::Transpose(_) | EventKind::Keep(_))
        ) && from_keys.iter().any(|from| {
            spec.sources
                .values()
                .filter(|other| other.contains(from))
                .count()
                > 1
        })
    })
}

/// Whether an in-place node of `spec` takes events from a node nothing else reads: the graph then edits
/// the source's buffer in place.
fn has_unshared_edit(spec: &EventSpec) -> bool {
    spec.sources.iter().any(|(to, from_keys)| {
        matches!(
            spec.kinds.get(to),
            Some(EventKind::Transpose(_) | EventKind::Keep(_))
        ) && from_keys.iter().any(|from| {
            spec.sources
                .values()
                .filter(|other| other.contains(from))
                .count()
                == 1
        })
    })
}

#[test]
fn random_event_graphs_with_in_place_ports_give_the_modelled_events_on_any_thread_count() {
    let mut shared = 0;
    let mut unshared = 0;
    for seed in 1..=120u64 {
        let spec = random_event_spec(seed);
        shared += usize::from(has_shared_edit(&spec));
        unshared += usize::from(has_unshared_edit(&spec));
        let mut results: Vec<BTreeMap<u64, Vec<(u64, u32)>>> = Vec::new();
        for workers in WORKERS {
            let (_graph, mut renderer, logs) = build_events(&spec, workers);
            for _ in 0..3 {
                renderer.render(Samples::new(64), |_, _, _| {});
            }
            let seen: BTreeMap<u64, Vec<(u64, u32)>> = logs
                .iter()
                .map(|(key, recorded)| (*key, recorded.lock().unwrap().clone()))
                .collect();
            for (key, got) in &seen {
                let one = event_model(&spec, *key);
                let want: Vec<(u64, u32)> = (0..3u64)
                    .flat_map(|b| one.iter().map(move |&(o, w)| (64 * b + o as u64, w)))
                    .collect();
                assert_eq!(got, &want, "seed {seed}, recorder {key}, {workers} workers");
            }
            results.push(seen);
        }
        for result in &results[1..] {
            assert_eq!(&results[0], result, "seed {seed}");
        }
    }
    // The graphs have in-place edits of a shared source and of an unshared one, or the test proves nothing.
    assert!(shared > 50, "{shared}");
    assert!(unshared > 10, "{unshared}");
}

// ------------------------------------------------------------------ random legal edit sequences

/// The signal of node `n` at source time `tau` in the graph `sources` of the nodes `kinds`, a counter
/// starting at the frame `born` holds.
fn edited_ideal(
    kinds: &BTreeMap<u64, Kind>,
    sources: &BTreeMap<u64, Vec<u64>>,
    born: &BTreeMap<u64, usize>,
    n: u64,
    tau: i64,
) -> f64 {
    let sum = || {
        sources[&n]
            .iter()
            .map(|s| edited_ideal(kinds, sources, born, *s, tau))
            .sum::<f64>()
    };
    match kinds.get(&n) {
        Some(Kind::Counter(s)) => {
            let start = born[&n] as i64;
            if tau < start {
                0.0
            } else {
                s * ((tau - start) as f64 + 1.0)
            }
        }
        Some(Kind::Gain(g) | Kind::MutGain(g)) => g * sum(),
        Some(Kind::Latency(_)) | None => sum(),
    }
}

/// Renders `frames` frames in blocks of at most 128, and appends each output's frames to `collect`.
fn render_frames(
    renderer: &mut Renderer<f64>,
    frames: usize,
    mut collect: Option<&mut BTreeMap<u64, Vec<f64>>>,
) {
    let mut left = frames;
    while left > 0 {
        let n = left.min(128);
        renderer.render(Samples::new(n), |_, key, planes| {
            if let Some(map) = collect.as_deref_mut() {
                map.entry(key.get())
                    .or_default()
                    .extend_from_slice(planes.plane(0));
            }
        });
        left -= n;
    }
}

#[derive(Default, Debug)]
struct Tally {
    commits_checked: usize,
    refused_commits: usize,
    refused_edits: usize,
}

/// One random sequence of edits under a memory limit of `limit` bytes: each edit is committed and
/// either the plan renders the figure of the graph, or the commit is refused by name and the plan
/// that runs stays.
fn run_sequence(seed: u64, limit: usize, tally: &mut Tally) {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let config = RenderConfig::new(
        SampleRate::HZ_48000,
        MaxBlock::new(Samples::new(128)).unwrap(),
    );
    let (mut graph, mut renderer, _log) = Graph::<f64>::builder()
        .workers(0)
        .memory_limit(limit)
        .build(config)
        .unwrap();
    let outputs = [900u64, 901];
    let mut output_ports = BTreeMap::new();
    for o in outputs {
        output_ports.insert(
            o,
            graph.add_output(NodeKey::new(o), ChannelMap::MONO).unwrap(),
        );
    }
    let mut kinds: BTreeMap<u64, Kind> = BTreeMap::new();
    let mut sources: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    let mut declarations: BTreeMap<u64, Declaration> = BTreeMap::new();
    for o in outputs {
        sources.insert(o, vec![]);
    }
    let mut born: BTreeMap<u64, usize> = BTreeMap::new();
    let mut frames = 0usize;
    // A base of ten nodes, so that the edits meet graphs with paths that wait.
    for key in 1..=10u64 {
        let (kind, node): (Kind, Box<dyn Node<f64>>) = match key % 3 {
            0 => (Kind::Counter(2.0), Box::new(Counter(2.0))),
            1 => (Kind::Gain(0.5), Box::new(Gain(0.5))),
            _ => {
                let l = 20 + rng.below(380) as usize;
                (Kind::Latency(l), Box::new(LatencyDelay(l)))
            }
        };
        declarations.insert(key, graph.add(NodeKey::new(key), node).unwrap());
        kinds.insert(key, kind);
        sources.insert(key, vec![]);
    }
    let mut next_key = 11;
    // Whether an edit waits for a commit.
    let mut dirty = true;
    for _ in 0..18 {
        match rng.below(10) {
            0..=1 if next_key < 20 => {
                let key = next_key;
                next_key += 1;
                let (kind, node): (Kind, Box<dyn Node<f64>>) = match rng.below(3) {
                    0 => {
                        let s = [1.0, 2.0, 4.0][rng.below(3) as usize];
                        (Kind::Counter(s), Box::new(Counter(s)))
                    }
                    1 => {
                        let g = [1.0, 2.0, 0.5][rng.below(3) as usize];
                        (Kind::Gain(g), Box::new(Gain(g)))
                    }
                    _ => {
                        let l = 1 + rng.below(400) as usize;
                        (Kind::Latency(l), Box::new(LatencyDelay(l)))
                    }
                };
                declarations.insert(key, graph.add(NodeKey::new(key), node).unwrap());
                kinds.insert(key, kind);
                sources.insert(key, vec![]);
                dirty = true;
            }
            0..=5 => {
                let keys: Vec<u64> = kinds.keys().copied().collect();
                let from = keys[rng.below(keys.len() as u64) as usize];
                let targets: Vec<u64> = keys
                    .iter()
                    .copied()
                    .filter(|t| !matches!(kinds[t], Kind::Counter(_)))
                    .chain(outputs)
                    .collect();
                let to = targets[rng.below(targets.len() as u64) as usize];
                let source = audio_source(NodeKey::new(from), &declarations[&from]);
                let wire = match output_ports.get(&to) {
                    Some(port) => Wire::audio(source, *port),
                    None => Wire::audio(source, audio_sink(NodeKey::new(to), &declarations[&to])),
                };
                match graph.connect(wire) {
                    Ok(()) => {
                        sources.get_mut(&to).unwrap().push(from);
                        dirty = true;
                    }
                    Err(error) => {
                        // A named refusal that leaves the graph as it was.
                        assert!(
                            matches!(
                                error,
                                tutti_graph::EditError::Cycle(_)
                                    | tutti_graph::EditError::DuplicateWire(_)
                            ),
                            "seed {seed}: {error:?}"
                        );
                        tally.refused_edits += 1;
                    }
                }
            }
            6..=8 => {
                let wires: Vec<Wire> = graph.topology().wires().collect();
                if !wires.is_empty() {
                    let wire = wires[rng.below(wires.len() as u64) as usize];
                    let Wire::Audio { from, to } = wire else {
                        unreachable!("the graph has audio wires only")
                    };
                    assert_eq!(graph.disconnect(wire), Ok(true));
                    let list = sources.get_mut(&to.node.get()).unwrap();
                    list.remove(list.iter().position(|s| *s == from.node.get()).unwrap());
                    dirty = true;
                }
            }
            _ => {
                let keys: Vec<u64> = kinds.keys().copied().collect();
                if keys.len() >= 4 {
                    let key = keys[rng.below(keys.len() as u64) as usize];
                    graph.remove(NodeKey::new(key)).unwrap();
                    kinds.remove(&key);
                    sources.remove(&key);
                    declarations.remove(&key);
                    for list in sources.values_mut() {
                        list.retain(|s| *s != key);
                    }
                    dirty = true;
                }
            }
        }
        if !dirty {
            continue;
        }
        graph.collect();
        // A commit is adopted at the start of the next block: the nodes it brings start there.
        let ticket = match graph.commit() {
            Ok(ticket) => ticket,
            Err(CommitError::Build(BuildError::Alloc(AllocError::NoRoom { .. }))) => {
                // Refused by name: the plan that runs stays, and the edits wait for the next commit.
                tally.refused_commits += 1;
                continue;
            }
            Err(error) => panic!("seed {seed}: a commit was refused with {error:?}"),
        };
        dirty = false;
        let adopted_at = frames;
        render_frames(&mut renderer, 1, None);
        frames += 1;
        assert!(graph.is_adopted(ticket));
        for key in kinds.keys() {
            born.entry(*key).or_insert(adopted_at);
        }
        // Render until every path and every line holds frames made under this graph, then compare a block.
        let line_frames: usize = kinds
            .values()
            .map(|kind| if let Kind::Latency(l) = kind { *l } else { 0 })
            .sum();
        let latency = graph.latency().get().get();
        let warm_up = 2 * (latency + line_frames) + 600;
        render_frames(&mut renderer, warm_up, None);
        let mut seen = BTreeMap::new();
        render_frames(&mut renderer, 100, Some(&mut seen));
        let first = frames + warm_up;
        frames = first + 100;
        for (output, values) in seen {
            for (i, v) in values.iter().enumerate() {
                let t = (first + i) as i64;
                let want = edited_ideal(&kinds, &sources, &born, output, t - latency as i64);
                assert_eq!(
                    *v, want,
                    "seed {seed}, output {output}, frame {t}, latency {latency}"
                );
            }
        }
        tally.commits_checked += 1;
    }
}

#[test]
fn legal_edit_sequences_commit_a_plan_that_renders_the_figure_or_refuse_by_name_and_never_panic() {
    let mut tally = Tally::default();
    for seed in 1..=40u64 {
        for limit in [48 << 10, 96 << 10, 192 << 10, 1 << 20] {
            run_sequence(seed, limit, &mut tally);
        }
    }
    assert!(tally.commits_checked >= 500, "{tally:?}");
    assert!(tally.refused_commits >= 1, "{tally:?}");
    assert!(tally.refused_edits >= 1, "{tally:?}");
}
