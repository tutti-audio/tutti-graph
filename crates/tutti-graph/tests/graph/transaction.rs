//! [`Graph::transaction`]: after one that fails, the graph, its sound and what its nodes hold are as
//! when it began.

use crate::nodes::{
    Counter, EventLatency, EventLog, Gain, LatencyDelay, OncePerBlockSource, Recorder, event_log,
};
use crate::rig::{BLOCK, Bits, Rng, audio_wire, event_wire, graph_f64, key, render_bits};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tutti_graph::{ChannelMap, CommitError, EditError, Graph, Node, Port, Renderer, Wire};

/// Sounds with state: two counters, one behind a gain and a delay, and events on a delayed way to
/// a recorder.
struct PlayingGraph {
    graph: Graph<f64>,
    renderer: Renderer<f64>,
    events: EventLog,
}

/// Wires the audio of node `from` to the output `output`.
fn wire_to_output(graph: &mut Graph<f64>, from: u64, output: u64) {
    graph.connect_audio(key(from), key(output)).unwrap();
}

impl PlayingGraph {
    fn new() -> Self {
        let (mut graph, renderer, _log) = graph_f64(0, BLOCK);
        let events = event_log();
        graph.add(key(1), Counter(1.0)).unwrap();
        graph.add(key(2), Gain(2.0)).unwrap();
        graph.add(key(3), LatencyDelay(40)).unwrap();
        graph.add(key(4), Counter(10.0)).unwrap();
        graph.add(key(5), OncePerBlockSource(3)).unwrap();
        graph.add(key(6), EventLatency(100)).unwrap();
        graph.add(key(7), Recorder(events.clone())).unwrap();
        graph.add_output(key(100), ChannelMap::MONO).unwrap();
        graph.add_output(key(101), ChannelMap::MONO).unwrap();
        graph.add_output(key(104), ChannelMap::STEREO).unwrap();
        // Its way to the recorder is shorter, so its events wait on the wire.
        graph.add(key(10), OncePerBlockSource(5)).unwrap();
        graph.connect_audio(key(1), key(2)).unwrap();
        graph.connect_audio(key(2), key(3)).unwrap();
        wire_to_output(&mut graph, 3, 100);
        wire_to_output(&mut graph, 4, 101);
        graph.connect_events(key(5), key(6)).unwrap();
        graph.connect_events(key(6), key(7)).unwrap();
        graph.connect_events(key(10), key(7)).unwrap();
        graph.commit().unwrap();
        Self {
            graph,
            renderer,
            events,
        }
    }

    /// The sound of `blocks` blocks.
    fn render(&mut self, blocks: usize) -> Vec<Bits> {
        (0..blocks)
            .map(|_| render_bits(&mut self.renderer, BLOCK))
            .collect()
    }

    fn recorded(&self) -> Vec<(u64, u32)> {
        self.events.lock().unwrap().clone()
    }
}

/// Every kind of edit, on nodes that play.
fn edit_everything(graph: &mut Graph<f64>) {
    // A node replaced under its key, and wired again.
    graph.remove(key(2)).unwrap();
    graph.add(key(2), Gain(3.0)).unwrap();
    graph.connect_audio(key(1), key(2)).unwrap();
    graph.connect_audio(key(2), key(3)).unwrap();
    // A source with state, replaced.
    graph.remove(key(4)).unwrap();
    graph.add(key(4), Counter(5.0)).unwrap();
    wire_to_output(graph, 4, 101);
    // An event wire, and a node in the middle of the events.
    let wire = event_wire(graph, 5, 6);
    assert!(graph.disconnect(wire).unwrap());
    graph.remove(key(6)).unwrap();
    // A delay gone, so that the latency of the graph changes.
    graph.remove(key(3)).unwrap();
    graph.connect_audio(key(2), key(100)).unwrap();
    // An output taken out and put back with other channels.
    graph.remove(key(101)).unwrap();
    graph.add_output(key(101), ChannelMap::STEREO).unwrap();
    // A stereo output gone.
    graph.remove(key(104)).unwrap();
    // New nodes and a new output.
    graph.add(key(8), LatencyDelay(7)).unwrap();
    graph.add_output(key(102), ChannelMap::MONO).unwrap();
    graph.connect_audio(key(1), key(8)).unwrap();
    wire_to_output(graph, 8, 102);
}

/// A transaction that makes the edits of `edit` and then fails.
fn edit_and_undo(graph: &mut Graph<f64>, edit: impl FnOnce(&mut Graph<f64>)) {
    let result: Result<(), ()> = graph.transaction(|graph| {
        edit(graph);
        Err(())
    });
    assert_eq!(result, Err(()));
}

/// A transaction that makes the edits of `edit` and keeps them.
fn edit_and_keep(graph: &mut Graph<f64>, edit: impl FnOnce(&mut Graph<f64>)) {
    let result: Result<(), ()> = graph.transaction(|graph| {
        edit(graph);
        Ok(())
    });
    assert_eq!(result, Ok(()));
}

#[test]
fn a_failed_transaction_in_a_new_graph_leaves_it_empty() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    edit_and_undo(&mut graph, |graph| {
        graph.add(key(1), Counter(1.0)).unwrap();
        graph.add_output(key(100), ChannelMap::MONO).unwrap();
        wire_to_output(graph, 1, 100);
    });
    let empty = graph_f64(0, BLOCK).0;
    assert_eq!(graph.topology(), empty.topology());
    assert!(graph.node_metrics(key(1)).is_none());
    let ticket = graph.commit().unwrap().generation;
    assert_eq!(ticket.get(), 0, "nothing is sent");
    assert!(render_bits(&mut renderer, BLOCK).is_empty());
    // The keys are free.
    graph.add(key(1), Counter(1.0)).unwrap();
}

#[test]
fn a_failed_transaction_leaves_the_sound_and_what_the_nodes_hold_as_they_were() {
    let (mut edited, mut untouched) = (PlayingGraph::new(), PlayingGraph::new());
    assert_eq!(edited.render(5), untouched.render(5));
    let before = edited.graph.topology().clone();
    let latency = edited.graph.output_latency();
    let ticket = edited.graph.commit().unwrap().generation;

    edit_and_undo(&mut edited.graph, |graph| {
        edit_everything(graph);
        assert_ne!(*graph.topology(), before);
    });

    assert_eq!(*edited.graph.topology(), before);
    assert_eq!(
        edited.graph.commit().unwrap().generation,
        ticket,
        "nothing to send"
    );
    assert_eq!(edited.graph.output_latency(), latency);
    assert_eq!(edited.render(10), untouched.render(10));
    assert_eq!(edited.recorded(), untouched.recorded());

    // A later commit finds the same nodes, with what they hold.
    for playing in [&mut edited, &mut untouched] {
        playing.graph.add(key(9), Gain(0.5)).unwrap();
        playing
            .graph
            .add_output(key(103), ChannelMap::MONO)
            .unwrap();
        playing.graph.connect_audio(key(1), key(9)).unwrap();
        wire_to_output(&mut playing.graph, 9, 103);
        playing.graph.commit().unwrap();
    }
    assert_eq!(edited.render(20), untouched.render(20));
    assert_eq!(edited.recorded(), untouched.recorded());
    assert!(!edited.recorded().is_empty());
}

/// Edits that no commit has sent: a node replaced, a new one and its output.
fn edit_without_commit(graph: &mut Graph<f64>) {
    graph.remove(key(4)).unwrap();
    graph.add(key(4), Counter(3.0)).unwrap();
    wire_to_output(graph, 4, 101);
    graph.add(key(11), Counter(100.0)).unwrap();
    graph.add_output(key(105), ChannelMap::MONO).unwrap();
    wire_to_output(graph, 11, 105);
}

#[test]
fn a_failed_transaction_keeps_the_edits_made_before_it() {
    let (mut edited, mut untouched) = (PlayingGraph::new(), PlayingGraph::new());
    assert_eq!(edited.render(3), untouched.render(3));
    edit_without_commit(&mut edited.graph);
    edit_without_commit(&mut untouched.graph);
    let before = edited.graph.topology().clone();
    edit_and_undo(&mut edited.graph, |graph| {
        // What no commit has sent is removed, and one of its keys used again.
        graph.remove(key(11)).unwrap();
        graph.remove(key(105)).unwrap();
        graph.remove(key(4)).unwrap();
        graph.add(key(4), Gain(1.0)).unwrap();
        graph.add(key(11), Counter(7.0)).unwrap();
        graph.remove(key(1)).unwrap();
    });
    assert_eq!(*edited.graph.topology(), before);
    edited.graph.commit().unwrap();
    untouched.graph.commit().unwrap();
    assert_eq!(edited.render(10), untouched.render(10));
    assert_eq!(edited.recorded(), untouched.recorded());
}

#[test]
fn edits_made_over_an_untaken_commit_are_heard_after_a_failed_transaction() {
    let (mut edited, mut untouched) = (PlayingGraph::new(), PlayingGraph::new());
    for playing in [&mut edited, &mut untouched] {
        playing.render(3);
        playing.graph.remove(key(2)).unwrap();
        playing.graph.commit().unwrap();
        // The renderer has not taken that commit.
        edit_without_commit(&mut playing.graph);
    }
    edit_and_undo(&mut edited.graph, |graph| {
        graph.remove(key(11)).unwrap();
        graph.remove(key(1)).unwrap();
    });
    for playing in [&mut edited, &mut untouched] {
        playing.render(2);
        playing.graph.commit().unwrap();
    }
    let heard = edited.render(5);
    assert_eq!(heard, untouched.render(5));
    assert!(heard[4].contains_key(&105), "the first edits are heard");
}

#[test]
fn a_kept_transaction_waits_for_the_commit() {
    let (mut edited, mut untouched) = (PlayingGraph::new(), PlayingGraph::new());
    edited.render(3);
    untouched.render(3);
    edit_and_keep(&mut edited.graph, edit_without_commit);
    edit_without_commit(&mut untouched.graph);
    assert_eq!(edited.graph.topology(), untouched.graph.topology());
    edited.graph.commit().unwrap();
    untouched.graph.commit().unwrap();
    assert_eq!(edited.render(10), untouched.render(10));
}

#[test]
fn a_transaction_inside_another_is_kept_or_undone_by_itself() {
    let (mut edited, mut untouched) = (PlayingGraph::new(), PlayingGraph::new());
    edited.render(3);
    untouched.render(3);
    // Inner fails, outer keeps.
    edit_and_keep(&mut edited.graph, |graph| {
        edit_without_commit(graph);
        edit_and_undo(graph, |graph| {
            graph.remove(key(11)).unwrap();
            graph.remove(key(2)).unwrap();
        });
    });
    edit_without_commit(&mut untouched.graph);
    assert_eq!(edited.graph.topology(), untouched.graph.topology());

    // Inner keeps, outer fails: both are undone, with what only the inner one removed, and what
    // the outer one had added by then.
    let before = edited.graph.topology().clone();
    edit_and_undo(&mut edited.graph, |graph| {
        graph.add(key(12), Counter(1.0)).unwrap();
        graph.remove(key(1)).unwrap();
        edit_and_keep(graph, |graph| {
            graph.remove(key(2)).unwrap();
            graph.remove(key(12)).unwrap();
            graph.add(key(1), Counter(9.0)).unwrap();
            graph.add(key(12), Gain(1.0)).unwrap();
        });
    });
    assert_eq!(*edited.graph.topology(), before);
    edited.graph.commit().unwrap();
    untouched.graph.commit().unwrap();
    assert_eq!(edited.render(10), untouched.render(10));
    assert_eq!(edited.recorded(), untouched.recorded());
}

#[test]
fn a_commit_inside_a_transaction_is_refused() {
    let mut playing = PlayingGraph::new();
    let before = playing.graph.topology().clone();
    let result = playing.graph.transaction(|graph| {
        assert!(matches!(graph.commit(), Err(CommitError::InTransaction)));
        graph.remove(key(1)).unwrap();
        edit_and_keep(graph, |graph| {
            assert!(matches!(graph.commit(), Err(CommitError::InTransaction)));
        });
        graph.commit()
    });
    assert!(matches!(result, Err(CommitError::InTransaction)));
    assert_eq!(*playing.graph.topology(), before);
    playing.graph.commit().unwrap();
}

#[test]
fn a_panic_in_a_transaction_undoes_its_edits() {
    let mut playing = PlayingGraph::new();
    let before = playing.graph.topology().clone();
    let panicked = catch_unwind(AssertUnwindSafe(|| {
        playing.graph.transaction(|graph| -> Result<(), ()> {
            graph.remove(key(1)).unwrap();
            panic!("half way");
        })
    }));
    assert!(panicked.is_err());
    assert_eq!(*playing.graph.topology(), before);
    // No transaction is left open.
    playing.graph.commit().unwrap();
}

#[test]
fn a_failed_transaction_undoes_a_key_removed_added_and_removed_again() {
    let (mut edited, mut untouched) = (PlayingGraph::new(), PlayingGraph::new());
    edited.render(2);
    untouched.render(2);
    let before = edited.graph.topology().clone();
    edit_and_undo(&mut edited.graph, |graph| {
        graph.remove(key(4)).unwrap();
        graph.add(key(4), Gain(1.0)).unwrap();
        graph.remove(key(4)).unwrap();
        graph.add(key(4), Counter(7.0)).unwrap();
        // And a key that was free.
        graph.add(key(9), Counter(1.0)).unwrap();
        graph.remove(key(9)).unwrap();
        graph.add_output(key(9), ChannelMap::MONO).unwrap();
    });
    assert_eq!(*edited.graph.topology(), before);
    edited.graph.commit().unwrap();
    assert_eq!(edited.render(5), untouched.render(5));
}

#[test]
fn events_on_their_way_arrive_after_a_removed_node_is_brought_back() {
    // The recorder, and the source whose events wait on the wire to it.
    for removed in [7, 10] {
        let (mut edited, mut untouched) = (PlayingGraph::new(), PlayingGraph::new());
        edited.render(3);
        untouched.render(3);
        edit_and_undo(&mut edited.graph, |graph| {
            graph.remove(key(removed)).unwrap()
        });
        for playing in [&mut edited, &mut untouched] {
            playing.graph.add(key(9), Gain(0.5)).unwrap();
            playing.graph.commit().unwrap();
        }
        assert_eq!(edited.render(20), untouched.render(20));
        assert_eq!(edited.recorded(), untouched.recorded(), "node {removed}");
    }
}

#[test]
fn a_failed_transaction_takes_back_a_wire_turned_round() {
    let (mut graph, _renderer, _log) = graph_f64(0, BLOCK);
    graph.add(key(1), Gain(1.0)).unwrap();
    graph.add(key(2), Gain(1.0)).unwrap();
    let forward = graph.connect_audio(key(1), key(2)).unwrap();
    let before = graph.topology().clone();
    edit_and_undo(&mut graph, |graph| {
        assert!(graph.disconnect(forward).unwrap());
        graph.connect_audio(key(2), key(1)).unwrap();
    });
    assert_eq!(*graph.topology(), before);
}

#[test]
fn a_failed_transaction_drops_what_it_added() {
    let mut graph = graph_f64(0, BLOCK).0;
    let drop_count = Arc::new(AtomicUsize::new(0));
    edit_and_undo(&mut graph, |graph| {
        graph
            .add(key(9), DropCounted(Arc::clone(&drop_count)))
            .unwrap();
        assert_eq!(drop_count.load(Ordering::SeqCst), 0);
    });
    assert_eq!(drop_count.load(Ordering::SeqCst), 1);
}

#[test]
fn a_node_removed_in_a_kept_transaction_is_dropped_when_it_ends() {
    let mut graph = graph_f64(0, BLOCK).0;
    let drop_count = Arc::new(AtomicUsize::new(0));
    graph
        .add(key(9), DropCounted(Arc::clone(&drop_count)))
        .unwrap();
    edit_and_keep(&mut graph, |graph| {
        edit_and_keep(graph, |graph| graph.remove(key(9)).unwrap());
        assert_eq!(drop_count.load(Ordering::SeqCst), 0);
    });
    assert_eq!(drop_count.load(Ordering::SeqCst), 1);
}

/// A node with no ports whose processor counts its drop.
struct DropCounted(Arc<AtomicUsize>);

struct DropCountedProcessor(Arc<AtomicUsize>);

impl Node<f64> for DropCounted {
    fn prepare(
        &mut self,
        _: &mut tutti_graph::PrepareContext<'_>,
    ) -> Result<
        (
            tutti_graph::Declaration,
            Box<dyn tutti_graph::Processor<f64>>,
        ),
        tutti_graph::PrepareError,
    > {
        Ok((
            tutti_graph::Declaration::new(),
            Box::new(DropCountedProcessor(Arc::clone(&self.0))),
        ))
    }
}

impl tutti_graph::Processor<f64> for DropCountedProcessor {
    fn process(&mut self, _: &mut tutti_graph::Io<'_, '_, f64>) {}
}

impl Drop for DropCountedProcessor {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn a_transaction_with_no_edit_changes_nothing() {
    let mut playing = PlayingGraph::new();
    let before = playing.graph.topology().clone();
    let ticket = playing.graph.commit().unwrap().generation;
    edit_and_undo(&mut playing.graph, |graph| {
        // A refused call is no edit.
        assert_eq!(graph.remove(key(50)), Err(EditError::UnknownNode(key(50))));
    });
    edit_and_keep(&mut playing.graph, |_| {});
    assert_eq!(*playing.graph.topology(), before);
    assert_eq!(playing.graph.commit().unwrap().generation, ticket);
}

#[test]
fn a_failed_transaction_once_the_renderer_is_dropped_puts_the_topology_back() {
    let mut playing = PlayingGraph::new();
    let before = playing.graph.topology().clone();
    drop(playing.renderer);
    edit_and_undo(&mut playing.graph, edit_everything);
    assert_eq!(*playing.graph.topology(), before);
    playing.graph.add(key(9), Gain(0.5)).unwrap();
    assert!(matches!(
        playing.graph.commit(),
        Err(CommitError::Disconnected)
    ));
}

// ------------------------------------------------------------------ random edits against a model

/// What a random test adds under a key.
#[derive(Clone, Copy, Debug)]
enum NodeKind {
    Source(f64),
    Gain(f64),
    Latency(usize),
    Output,
}

/// The nodes and wires a graph should have, kept apart from the graph.
#[derive(Clone, Default)]
struct GraphModel {
    nodes: std::collections::BTreeMap<u64, NodeKind>,
    wires: std::collections::BTreeSet<(u64, u64)>,
}

/// A source whose value does not depend on when it started, so that graphs built at different
/// times sound the same.
struct ConstantSource(f64);

impl Node<f64> for ConstantSource {
    fn prepare(
        &mut self,
        _: &mut tutti_graph::PrepareContext<'_>,
    ) -> Result<
        (
            tutti_graph::Declaration,
            Box<dyn tutti_graph::Processor<f64>>,
        ),
        tutti_graph::PrepareError,
    > {
        let mut declaration = tutti_graph::Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        let level = self.0;
        Ok((
            declaration,
            Box::new(ConstantSourceProcessor { out, level }),
        ))
    }
}

struct ConstantSourceProcessor {
    out: tutti_graph::AudioOutput,
    level: f64,
}

impl tutti_graph::Processor<f64> for ConstantSourceProcessor {
    fn process(&mut self, io: &mut tutti_graph::Io<'_, '_, f64>) {
        io.audio_output(self.out).plane_mut(0).fill(self.level);
    }
}

fn add_node_of_kind(graph: &mut Graph<f64>, number: u64, kind: NodeKind) {
    match kind {
        NodeKind::Source(level) => drop(graph.add(key(number), ConstantSource(level)).unwrap()),
        NodeKind::Gain(gain) => drop(graph.add(key(number), Gain(gain)).unwrap()),
        NodeKind::Latency(frames) => drop(graph.add(key(number), LatencyDelay(frames)).unwrap()),
        NodeKind::Output => drop(graph.add_output(key(number), ChannelMap::MONO).unwrap()),
    }
}

/// The wire between two keys, whose kinds take one.
fn wire_between(graph: &Graph<f64>, model: &GraphModel, from: u64, to: u64) -> Wire {
    match model.nodes[&to] {
        NodeKind::Output => {
            let source =
                crate::rig::audio_source(key(from), crate::rig::declaration_of(graph, from));
            let declaration = crate::rig::declaration_of(graph, to);
            let [input] = declaration.audio_inputs().indices().unwrap();
            Wire::audio(source, Port::new(key(to), input))
        }
        _ => audio_wire(graph, from, to),
    }
}

/// One random edit, made to the graph and to the model. Wires go both ways; one that would close
/// a loop is refused and left out.
fn edit_at_random(graph: &mut Graph<f64>, model: &mut GraphModel, rng: &mut Rng) {
    match rng.below(5) {
        0 | 1 => {
            let number = 1 + rng.below(12);
            if model.nodes.remove(&number).is_some() {
                graph.remove(key(number)).unwrap();
                model
                    .wires
                    .retain(|&(from, to)| from != number && to != number);
            } else {
                let kind = match rng.below(4) {
                    0 => NodeKind::Source([1.0, 2.0, 4.0][rng.below(3) as usize]),
                    1 => NodeKind::Gain([0.5, 2.0][rng.below(2) as usize]),
                    2 => NodeKind::Latency(1 + rng.below(40) as usize),
                    _ => NodeKind::Output,
                };
                add_node_of_kind(graph, number, kind);
                model.nodes.insert(number, kind);
            }
        }
        _ => {
            let sources: Vec<u64> = model
                .nodes
                .iter()
                .filter(|(_, kind)| !matches!(kind, NodeKind::Output))
                .map(|(&number, _)| number)
                .collect();
            let sinks: Vec<u64> = model
                .nodes
                .iter()
                .filter(|(_, kind)| !matches!(kind, NodeKind::Source(_)))
                .map(|(&number, _)| number)
                .collect();
            if sources.is_empty() || sinks.is_empty() {
                return;
            }
            let from = sources[rng.below(sources.len() as u64) as usize];
            let to = sinks[rng.below(sinks.len() as u64) as usize];
            if from == to {
                return;
            }
            let wire = wire_between(graph, model, from, to);
            if model.wires.remove(&(from, to)) {
                assert!(graph.disconnect(wire).unwrap());
            } else {
                match graph.connect(wire) {
                    Ok(()) => drop(model.wires.insert((from, to))),
                    Err(EditError::Cycle(_)) => {}
                    Err(error) => panic!("{error}"),
                }
            }
        }
    }
}

/// A graph built from the model alone, committed.
fn build_from_model(model: &GraphModel) -> (Graph<f64>, Renderer<f64>) {
    let (mut graph, renderer, _log) = graph_f64(0, BLOCK);
    for (&number, &kind) in &model.nodes {
        add_node_of_kind(&mut graph, number, kind);
    }
    for &(from, to) in &model.wires {
        // The wires of a graph close no loop, in any order of connecting.
        let wire = wire_between(&graph, model, from, to);
        graph.connect(wire).unwrap();
    }
    graph.commit().unwrap();
    (graph, renderer)
}

/// What the outputs play once every delay line has filled, which depends on the graph alone.
fn steady_sound(renderer: &mut Renderer<f64>) -> Bits {
    for _ in 0..60 {
        render_bits(renderer, BLOCK);
    }
    render_bits(renderer, BLOCK)
}

/// Some random edits in a transaction, with more transactions inside, which is kept or undone at
/// random. The model is what the graph should have after it.
fn transact_at_random(graph: &mut Graph<f64>, model: &mut GraphModel, rng: &mut Rng, depth: u32) {
    let before = model.clone();
    let result = graph.transaction(|graph| {
        for _ in 0..rng.below(8) {
            if depth < 3 && rng.below(6) == 0 {
                transact_at_random(graph, model, rng, depth + 1);
            } else {
                edit_at_random(graph, model, rng);
            }
        }
        if rng.below(2) == 0 { Ok(()) } else { Err(()) }
    });
    if result.is_err() {
        *model = before;
    }
}

#[test]
fn random_transactions_leave_the_graph_the_model_says() {
    for seed in 1..=200u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
        let mut model = GraphModel::default();
        for round in 0..8 {
            let at = format!("seed {seed}, round {round}");
            // Edits outside any transaction, which may wait through several of them.
            for _ in 0..rng.below(5) {
                edit_at_random(&mut graph, &mut model, &mut rng);
            }
            transact_at_random(&mut graph, &mut model, &mut rng, 1);
            let (direct, mut direct_renderer) = build_from_model(&model);
            assert_eq!(graph.topology(), direct.topology(), "{at}");
            if rng.below(3) != 0 {
                graph.commit().unwrap();
                assert_eq!(
                    steady_sound(&mut renderer),
                    steady_sound(&mut direct_renderer),
                    "{at}"
                );
            }
        }
    }
}
