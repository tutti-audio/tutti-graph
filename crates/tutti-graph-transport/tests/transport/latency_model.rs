//! Random runs of a publisher with a graph in small: blocks rendered at random moments, also
//! while a change is committed, nodes that compute as far ahead as their latency, commands,
//! latencies that grow and shrink, and graphs that remove a node with a last call, which the
//! renderer spends a block of the old graph on.
//!
//! A second kind of run gives commands of every kind between such commits, and looks at the order
//! they take effect in.

use std::cell::RefCell;
use std::collections::BTreeMap;

use tutti_graph_node::tutti_rt_seqlock::Generation;
use tutti_graph_node::{Commit, RunningWriter, running_gauge};
use tutti_graph_transport::{TransportPublisher, TransportSource};
use tutti_music::MeterMap;
use tutti_tempo::TempoMap;
use tutti_timeline::{
    At, Command, CommandId, CommandResult, LoopRegion, PlayState, StopMode, Transport,
};
use tutti_units::{Beat, BeatDuration, Bpm, Frame, SampleRate, Samples};

const BLOCK: u64 = 16;
const LATENCIES: [u64; 5] = [0, 24, 80, 200, 640];
const RUNS: u64 = 6_000;
const STEPS: u64 = 40;

/// A generator of numbers that are the same on every run (xorshift).
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }
}

/// A node that computes `halves` halves of the graph's latency ahead.
#[derive(Clone, Copy)]
struct Node {
    halves: u64,
    lead: u64,
    /// Whether the last frame it computed played, and the beat there.
    last: Option<(bool, Beat)>,
}

/// The plan of a commit, as the renderer is sent it.
#[derive(Clone, Copy)]
struct Plan {
    latency: u64,
    /// Whether it removes a node with a last call.
    removes_a_last_call: bool,
    ticket: Generation,
}

struct Graph {
    /// What says which plan the renderer runs, as it does.
    running: RunningWriter,
    /// The ticket of the plan committed last.
    ticket: u32,
    /// The frames rendered.
    rendered: u64,
    nodes: [Node; 3],
    /// The latency of the plan the renderer has.
    latency: u64,
    /// Whether the renderer has a plan.
    has_a_plan: bool,
    /// A plan committed and not yet taken.
    sent: Option<Plan>,
    /// A plan taken whose first block was the old plan's last.
    adopted: Option<Plan>,
    /// Whether a block has begun, and so has taken its plan, but its frames are not counted yet.
    inside_a_block: bool,
    /// What was computed for each frame.
    computed: Vec<Option<(bool, Beat)>>,
    /// The last frame that a node computed as playing.
    last_played: Option<u64>,
    log: Vec<String>,
}

impl Graph {
    fn new(running: RunningWriter) -> Self {
        let node = |halves| Node {
            halves,
            lead: 0,
            last: None,
        };
        Self {
            running,
            ticket: 0,
            rendered: 0,
            nodes: [node(0), node(1), node(2)],
            latency: 0,
            has_a_plan: false,
            sent: None,
            adopted: None,
            inside_a_block: false,
            computed: Vec::new(),
            last_played: None,
            log: Vec::new(),
        }
    }

    /// As the renderer's commit, which returns its ticket and that of the plan it takes the
    /// place of.
    fn send(&mut self, latency: u64, removes_a_last_call: bool) -> Commit {
        self.ticket += 1;
        let ticket = Generation::new(self.ticket);
        let replaced = self.sent.replace(Plan {
            latency,
            removes_a_last_call,
            ticket,
        });
        Commit::new(ticket, replaced.map(|plan| plan.ticket))
    }

    /// As the renderer, which takes the plan committed last as it begins a block. A plan that
    /// removes a node with a last call is taken in a block that the old one renders, and renders
    /// the next block before another is taken.
    fn take(&mut self) {
        let plan = if let Some(plan) = self.adopted.take() {
            plan
        } else {
            match self.sent.take() {
                Some(plan) if !plan.removes_a_last_call => plan,
                Some(plan) => {
                    self.adopted = Some(plan);
                    return;
                }
                None => return,
            }
        };
        let latency = plan.latency;
        self.has_a_plan = true;
        self.running.set(plan.ticket, Frame::new(self.rendered));
        if latency > self.latency {
            self.forgive_computed_starts();
        }
        // With less latency, what was computed further ahead is not what will be heard.
        if latency < self.latency {
            self.computed.truncate((self.rendered + latency) as usize);
        }
        self.latency = latency;
        for node in &mut self.nodes {
            let lead = latency * node.halves / 2;
            // One that goes back in the song computes frames again.
            if lead < node.lead {
                node.last = None;
            }
            node.lead = lead;
        }
    }

    /// Before a longer latency is taken: a node passes over frames that another has computed
    /// already, and a start among them is not one the publisher can move.
    fn forgive_computed_starts(&mut self) {
        for node in &mut self.nodes {
            let next = self.rendered + node.lead;
            if self.last_played.is_some_and(|last| last >= next) {
                node.last = None;
            }
        }
    }

    /// Takes the plan of a block, once, however long the block is under way.
    fn begin_block(&mut self) {
        if !self.inside_a_block {
            self.take();
            self.inside_a_block = true;
        }
    }

    fn render(&mut self, source: &TransportSource, seed: u64) {
        self.begin_block();
        self.inside_a_block = false;
        // As the renderer, which renders nothing and counts no frame before its first plan.
        if !self.has_a_plan {
            return;
        }
        let read = source.current();
        for node in &mut self.nodes {
            for frame in self.rendered + node.lead..self.rendered + node.lead + BLOCK {
                let position = read.at(Frame::new(frame)).position_at(Frame::new(frame));
                let now = (matches!(position.state, PlayState::Playing), position.beat);
                let index = frame as usize;
                if index >= self.computed.len() {
                    self.computed.resize(index + 1, None);
                }
                let known = *self.computed[index].get_or_insert(now);
                assert_eq!(
                    known, now,
                    "seed {seed}: frame {frame} changed, lead {}, at {}: {:#?}",
                    node.lead, self.rendered, self.log
                );
                // Stopped and then anything: the song is where it stopped, so a start that the
                // node passed over shows.
                if let Some((false, beat)) = node.last {
                    assert_eq!(
                        beat, now.1,
                        "seed {seed}: lead {} missed a start before {frame}, at {}: {:#?}",
                        node.lead, self.rendered, self.log
                    );
                }
                if now.0 {
                    self.last_played = self.last_played.max(Some(frame));
                }
                node.last = Some(now);
            }
        }
        self.rendered += BLOCK;
    }
}

fn stopped() -> Transport {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let rate = SampleRate::new(1_000.0).unwrap();
    Transport::new(
        tempo,
        MeterMap::default(),
        rate,
        Samples::new(BLOCK as usize),
    )
}

fn run(seed: u64) {
    let mut random = Random((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let (running, reader) = running_gauge();
    let mut transport = TransportPublisher::with_graph(stopped(), reader);
    let source = transport.source();
    let graph = RefCell::new(Graph::new(running));
    // Half the runs render no more than a block between their steps, so that commits follow each
    // other faster than a graph is sure to compute.
    let blocks_at_once = if seed.is_multiple_of(2) { 12 } else { 2 };
    let mut given = Vec::new();
    let mut told = Told::new();
    for _ in 0..STEPS {
        note_told(&transport, &given, &mut told);
        let rendered = graph.borrow().rendered;
        let now = Frame::new(rendered);
        match random.below(8) {
            0..=2 => {
                for _ in 0..random.below(blocks_at_once) {
                    graph.borrow_mut().render(&source, seed);
                }
            }
            3 => {
                transport.advance(now);
                check_told(&transport, &told, seed);
            }
            4 | 5 => {
                let at = match random.below(3) {
                    0 => At::NextBlock,
                    1 => At::Frame(Frame::new(rendered + random.below(900))),
                    _ => At::NextBar,
                };
                let command = if random.below(3) == 0 {
                    let mode = StopMode::Pause;
                    Command::Stop { at, mode }
                } else {
                    Command::Play { at }
                };
                graph
                    .borrow_mut()
                    .log
                    .push(format!("{rendered}: {command:?}"));
                // A full queue is refused.
                given.extend(transport.command(command, now));
            }
            _ => {
                let latency = LATENCIES[random.below(LATENCIES.len() as u64) as usize];
                let (before, after) = (random.below(4), random.below(4));
                let fails = random.below(8) == 0;
                let removes_a_last_call = random.below(3) == 0;
                // The renderer takes the plan of a block, and the commit is sent while it is
                // inside it.
                let is_inside_a_block = random.below(2) == 0;
                graph.borrow_mut().log.push(format!(
                    "{rendered}: latency {latency}, {before}+{after} blocks, fails {fails}, \
                     last call {removes_a_last_call}"
                ));
                let commit = || {
                    for _ in 0..before {
                        graph.borrow_mut().render(&source, seed);
                    }
                    if fails {
                        return Err(());
                    }
                    if is_inside_a_block {
                        graph.borrow_mut().begin_block();
                    }
                    // Before the first block the renderer has no graph to remove a node from.
                    let has_a_graph = graph.borrow().rendered > 0;
                    let removes_a_last_call = removes_a_last_call && has_a_graph;
                    let commit = graph.borrow_mut().send(latency, removes_a_last_call);
                    for _ in 0..after {
                        graph.borrow_mut().render(&source, seed);
                    }
                    Ok(commit)
                };
                let reachable = || Frame::new(graph.borrow().rendered);
                let committed =
                    transport.change_latency(Samples::new(latency as usize), reachable, commit);
                assert_eq!(committed.is_err(), fails);
            }
        }
    }
    for _ in 0..80 {
        graph.borrow_mut().render(&source, seed);
    }
    note_told(&transport, &given, &mut told);
    transport.advance(Frame::new(10_000_000));
    check_told(&transport, &told, seed);
}

/// No node sees the song start other than at its first frame, and no frame a node computed
/// changes.
#[test]
fn no_node_misses_a_start_or_sees_a_computed_frame_change() {
    // Every seed runs once, whichever thread takes it.
    const THREADS: u64 = 6;
    std::thread::scope(|scope| {
        for first in 0..THREADS {
            scope.spawn(move || (first..RUNS).step_by(THREADS as usize).for_each(run));
        }
    });
}

/// Returns a command for the next block, of any kind.
fn any_command(random: &mut Random) -> Command {
    let at = At::NextBlock;
    let beat = Beat::new(random.below(32) as f64);
    match random.below(6) {
        0 => Command::Play { at },
        1 => Command::Stop {
            at,
            mode: StopMode::Pause,
        },
        2 => Command::Seek { to: beat, at },
        3 => Command::Loop {
            region: LoopRegion::new(Beat::ZERO, beat + BeatDuration::new(4.0)),
            at,
        },
        4 => Command::Tempo {
            map: TempoMap::constant(Bpm::new(60.0 + random.below(120) as f64).unwrap()),
            at,
        },
        _ => Command::Meter {
            map: MeterMap::default(),
            at,
        },
    }
}

/// The frame `command_frame` last returned of each command.
type Told = BTreeMap<CommandId, Option<Frame>>;

/// Asks for the frame of each command of `ids` that waits, and checks that none is told of one
/// that does not.
fn note_told(transport: &TransportPublisher, ids: &[CommandId], told: &mut Told) {
    for &id in ids {
        if transport.machine().is_waiting(id) {
            told.insert(id, transport.command_frame(id));
        } else {
            assert_eq!(transport.command_frame(id), None, "{id:?} is done");
        }
    }
}

/// Checks that what the last `advance` applied took effect on the frame told of it.
fn check_told(transport: &TransportPublisher, told: &Told, seed: u64) {
    for finished in transport.finished() {
        if let CommandResult::Applied { frame } = finished.result {
            let id = finished.id;
            assert_eq!(told.get(&id), Some(&Some(frame)), "seed {seed}: {id:?}");
        }
    }
}

/// Keeps the frame each command that ended in the last `advance` took effect on.
fn note_applied(transport: &TransportPublisher, applied: &mut BTreeMap<CommandId, Frame>) {
    for finished in transport.finished() {
        if let CommandResult::Applied { frame } = finished.result {
            applied.insert(finished.id, frame);
        }
    }
}

fn run_commands_in_order(seed: u64) {
    let mut random = Random((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut transport = TransportPublisher::new(stopped());
    let mut rendered = 0;
    let mut applied = BTreeMap::new();
    let mut last_tempo = None;
    let mut waiting = Vec::new();
    // What `earliest_command_frame` returned last, and for each command that a commit of a longer
    // latency has not moved since it was given.
    let mut earliest = Frame::ZERO;
    let mut unmoved = BTreeMap::new();
    let mut last_latency = 0;
    let mut ticket = 0;
    let mut told = Told::new();
    for _ in 0..STEPS {
        note_told(&transport, &waiting, &mut told);
        let next = transport.earliest_command_frame(Frame::new(rendered));
        assert!(next >= earliest, "seed {seed}: {next:?} after {earliest:?}");
        earliest = next;
        match random.below(8) {
            0 => rendered += BLOCK * random.below(60),
            1 => {
                transport.advance(Frame::new(rendered));
                check_told(&transport, &told, seed);
                note_applied(&transport, &mut applied);
            }
            2 if !waiting.is_empty() => {
                let cancelled = waiting[random.below(waiting.len() as u64) as usize];
                let _ = transport.cancel_if(Frame::new(rendered), |id, _| id == cancelled);
            }
            2..=5 => {
                let command = any_command(&mut random);
                // A full queue is refused.
                if let Ok(id) = transport.command(command.clone(), Frame::new(rendered)) {
                    waiting.push(id);
                    unmoved.insert(id, next);
                    if let Command::Tempo { map, .. } = command {
                        last_tempo = Some((id, map));
                    }
                }
            }
            _ => {
                let latency = LATENCIES[random.below(LATENCIES.len() as u64) as usize];
                let during = BLOCK * random.below(4);
                let fails = random.below(8) == 0;
                let frames = std::cell::Cell::new(rendered);
                ticket += 1;
                let commit = || {
                    frames.set(frames.get() + during);
                    let commit = Commit::new(Generation::new(ticket), None);
                    if fails { Err(()) } else { Ok(commit) }
                };
                let reachable = || Frame::new(frames.get());
                let committed =
                    transport.change_latency(Samples::new(latency as usize), reachable, commit);
                assert_eq!(committed.is_err(), fails);
                rendered = frames.get();
                if latency > last_latency {
                    unmoved.clear();
                }
                if !fails {
                    last_latency = latency;
                }
            }
        }
    }
    note_told(&transport, &waiting, &mut told);
    transport.advance(Frame::new(1_000_000));
    check_told(&transport, &told, seed);
    note_applied(&transport, &mut applied);
    for (id, frame) in &unmoved {
        if let Some(applied) = applied.get(id) {
            assert_eq!(applied, frame, "seed {seed}: command {id:?}");
        }
    }
    // In the order of their numbers, which is the order given.
    let frames: Vec<Frame> = applied.values().copied().collect();
    assert!(
        frames.is_sorted(),
        "seed {seed}: a command took effect before one given earlier: {applied:?}"
    );
    if let Some((id, map)) = last_tempo
        && applied.contains_key(&id)
    {
        assert_eq!(*transport.transport().tempo_map(), map, "seed {seed}");
    }
}

/// Commands for the next block take effect in the order given, so that a newer one of any kind
/// wins over an older one, whatever is committed between them.
#[test]
fn commands_take_effect_in_the_order_given() {
    for seed in 0..RUNS {
        run_commands_in_order(seed);
    }
}

/// With a commit every block, latencies up and down, and a renderer that takes some of them, the
/// latency that counts is that of the graph that runs or of the one that waits, whichever is
/// longer, so a lower one counts in the end.
#[test]
fn a_lower_latency_counts_while_commits_go_on() {
    for seed in 0..RUNS {
        let mut random = Random((seed + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let (mut running, reader) = running_gauge();
        let mut transport = TransportPublisher::with_graph(stopped(), reader);
        let mut runs = 0;
        let mut waiting: Option<(Generation, usize)> = None;
        for step in 1..STEPS as u32 {
            let now = u64::from(step) * BLOCK;
            if random.below(2) == 0
                && let Some((ticket, latency)) = waiting.take()
            {
                running.set(ticket, Frame::new(now));
                runs = latency;
            }
            let latency = LATENCIES[random.below(LATENCIES.len() as u64) as usize] as usize;
            let ticket = Generation::new(step);
            let replaced = waiting.replace((ticket, latency)).map(|(ticket, _)| ticket);
            transport
                .change_latency(
                    Samples::new(latency),
                    || Frame::new(now),
                    || Ok::<_, ()>(Commit::new(ticket, replaced)),
                )
                .unwrap();
            assert_eq!(
                transport.latency(),
                Samples::new(runs.max(latency)),
                "seed {seed}: at {now}"
            );
        }
    }
}
