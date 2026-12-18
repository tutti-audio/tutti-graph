//! The latency budget as a property: whatever edits a `Graph` accepts, a draft compiled from it
//! passes `verify`, and an edit is refused exactly when it would make an arrival pass the budget.
//!
//! The test holds a small reference compiler for graphs of mono nodes: it computes the arrivals
//! and delays of 7.2 by repeated relaxation, which shares nothing with the `Graph`'s search, builds
//! one task per node and stages them by depth. A seeded generator makes the edits. The reference's
//! arrivals, delay lengths and alignment are the ones the verifier's own longest path finds, or
//! `verify` refuses the draft.

use crate::latency::{MAX, key, pass, wire};
use crate::property::Rng;
use std::collections::BTreeMap;
use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_graph_node::{Alignment, Arrival};
use tutti_graph_spec::{
    AudioSignal, BufferId, Buffers, Delay, DelaySite, Draft, EditError, EventSignal, Graph,
    NodeKey, Operation, Plan, Port, PortValues, Process, Program, Stages, Sum, Task, ValueId,
    VerifyError, Wire,
};
use tutti_units::Samples;

/// Each node's latency, and the edges of the audio wires between nodes and outputs.
struct Relaxation {
    latency: BTreeMap<NodeKey, usize>,
    edges: Vec<(NodeKey, NodeKey)>,
}

impl Relaxation {
    fn of(graph: &Graph, extra: Option<(NodeKey, NodeKey)>) -> Self {
        let latency = graph
            .node_keys()
            .map(|k| (k, graph.declaration(k).unwrap().latency().samples().get()))
            .collect();
        let edges = graph.wires().map(Wire::endpoints).chain(extra).collect();
        Self { latency, edges }
    }

    /// `a(n)` of 7.2 for every key, by relaxing every edge once per key.
    fn arrivals(&self) -> BTreeMap<NodeKey, usize> {
        let mut a: BTreeMap<NodeKey, usize> = self.latency.keys().map(|&k| (k, 0)).collect();
        for _ in 0..=self.latency.len() {
            for &(s, n) in &self.edges {
                let through = a[&s] + self.latency[&s];
                let slot = a.get_mut(&n).unwrap();
                *slot = (*slot).max(through);
            }
        }
        a
    }

    /// The length in edges of the longest path into each key.
    fn depths(&self) -> BTreeMap<NodeKey, usize> {
        let mut d: BTreeMap<NodeKey, usize> = self.latency.keys().map(|&k| (k, 0)).collect();
        for _ in 0..=self.latency.len() {
            for &(s, n) in &self.edges {
                let through = d[&s] + 1;
                let slot = d.get_mut(&n).unwrap();
                *slot = (*slot).max(through);
            }
        }
        d
    }
}

/// A draft for `graph`, a graph of mono nodes and mono outputs joined by audio wires, that follows
/// 7.2: a wire is delayed by `a(n) − a(s) − λ(s)`, and an output by `A − a(k)`.
fn compile(graph: &Graph) -> Draft {
    let relax = Relaxation::of(graph, None);
    let a = relax.arrivals();
    let depth = relax.depths();
    let nodes: Vec<NodeKey> = graph.nodes().map(|(k, _)| k).collect();
    let outputs: Vec<NodeKey> = graph.outputs().map(|(k, _)| k).collect();
    let alignment = outputs.iter().map(|k| a[k]).max().unwrap_or(0);
    let input_of = |k: NodeKey| {
        graph
            .declaration(k)
            .unwrap()
            .audio_inputs()
            .indices::<1>()
            .unwrap()[0]
    };

    // The delays, in key order, with the delay of an output after the sum of its port.
    let mut delays: BTreeMap<DelaySite, usize> = BTreeMap::new();
    for w in graph.wires() {
        let (s, n) = w.endpoints();
        let d = a[&n] - a[&s] - relax.latency[&s];
        if d > 0 {
            delays.insert(DelaySite::Wire(w), d);
        }
    }
    for &k in &outputs {
        let port = Port::new(k, input_of(k));
        let d = alignment - a[&k];
        if d > 0 && graph.audio_sources(port).next().is_some() {
            delays.insert(DelaySite::Output(port), d);
        }
    }

    // Value i < nodes.len() is the output of node i; the rest are made as the ops need them.
    let mut values = nodes.len();
    let mut fresh = || {
        values += 1;
        ValueId::<AudioSignal>::new((values - 1) as u32)
    };
    let value_of = |k: NodeKey| {
        ValueId::<AudioSignal>::new(nodes.iter().position(|&n| n == k).unwrap() as u32)
    };

    // Tasks in order of depth: a node's task, then an output's task if it has wires.
    let mut order: Vec<NodeKey> = nodes
        .iter()
        .copied()
        .chain(outputs.iter().copied().filter(|&k| {
            graph
                .audio_sources(Port::new(k, input_of(k)))
                .next()
                .is_some()
        }))
        .collect();
    order.sort_by_key(|k| (depth[k], *k));
    let mut tasks = Vec::new();
    let mut task_depth = Vec::new();
    let mut output_input: BTreeMap<NodeKey, Option<ValueId<AudioSignal>>> = BTreeMap::new();
    for k in order {
        let port = Port::new(k, input_of(k));
        let mut ops = Vec::new();
        let mut sources = Vec::new();
        for from in graph.audio_sources(port) {
            let w = Wire::Audio { from, to: port };
            let mut v = value_of(from.node);
            if let Some(&length) = delays.get(&DelaySite::Wire(w)) {
                let output = fresh();
                ops.push(Operation::DelayAudio(Delay {
                    input: v,
                    output,
                    site: DelaySite::Wire(w),
                    length: Samples::new(length),
                }));
                v = output;
            }
            sources.push(v);
        }
        let mut input = match sources.len() {
            0 => None,
            1 => Some(sources[0]),
            _ => {
                let output = fresh();
                ops.push(Operation::SumAudio(Sum {
                    inputs: sources.into(),
                    output,
                }));
                Some(output)
            }
        };
        if graph.is_output(k) {
            if let Some(&length) = delays.get(&DelaySite::Output(port)) {
                let (Some(source), output) = (input, fresh()) else {
                    unreachable!("an output with a delay has a wire")
                };
                ops.push(Operation::DelayAudio(Delay {
                    input: source,
                    output,
                    site: DelaySite::Output(port),
                    length: Samples::new(length),
                }));
                input = Some(output);
            }
            output_input.insert(k, input);
        } else {
            ops.push(Operation::Process(Process::new(
                k,
                Arrival::new(Samples::new(a[&k])),
                PortValues::new([input], [value_of(k)]),
                PortValues::new([], []),
            )));
        }
        tasks.push(Task::new(ops));
        task_depth.push(depth[&k]);
    }
    let mut levels: Vec<usize> = task_depth.clone();
    levels.sort_unstable();
    levels.dedup();
    // The tasks run in stage order, so they are stored by depth.
    let tasks_per_stage: Vec<usize> = levels
        .iter()
        .map(|&level| task_depth.iter().filter(|&&depth| depth == level).count())
        .collect();
    let mut by_depth: Vec<usize> = (0..tasks.len()).collect();
    by_depth.sort_by_key(|&t| task_depth[t]);
    let tasks: Vec<Task> = by_depth.into_iter().map(|t| tasks[t].clone()).collect();

    let program = Program::new(
        tasks,
        vec![ChannelCount::MONO; values],
        [],
        outputs
            .iter()
            .map(|&k| (k, output_input.get(&k).copied().flatten())),
    );
    let audio = Buffers::<AudioSignal>::new(
        (0..values).map(|v| BufferId::new(v as u32)),
        vec![ChannelCount::MONO; values],
    );
    let stages = Stages::new(tasks_per_stage).unwrap();
    Draft::new(
        program,
        stages,
        audio,
        Buffers::<EventSignal>::new([], []),
        ChannelCount::MONO,
        Alignment::new(Samples::new(alignment)),
    )
}

/// Compiles `graph` and asserts that `verify` accepts it.
#[track_caller]
fn verifies(graph: &Graph) {
    if graph.nodes().len() == 0 {
        return;
    }
    let draft = compile(graph);
    if let Err(error) = Plan::verify(graph, draft) {
        panic!("verify refused the draft of an accepted graph: {error}");
    }
}

/// How the edits of one run went.
#[derive(Default)]
struct Tally {
    wires: usize,
    refused: usize,
    refused_node: usize,
    removed: usize,
}

fn run(seed: u64, steps: usize) -> Tally {
    let mut rng = Rng(seed);
    let mut graph = Graph::new();
    let mut tally = Tally::default();
    let mut next = 1;
    for _ in 0..steps {
        let keys: Vec<NodeKey> = graph.node_keys().collect();
        let nodes: Vec<NodeKey> = graph.nodes().map(|(k, _)| k).collect();
        match rng.below(10) {
            0 | 1 if nodes.len() < 10 => {
                let frames = match rng.below(4) {
                    0 => 0,
                    1 => rng.below(100),
                    2 => 200_000 + rng.below(700_000),
                    _ => MAX - 500 + rng.below(1_000),
                };
                let result = graph.add_node(key(next), pass(frames));
                assert_eq!(result.is_err(), frames > MAX);
                if result.is_err() {
                    tally.refused_node += 1;
                }
                next += 1;
            }
            2 if graph.outputs().len() < 3 => {
                graph.add_output(key(next), ChannelMap::MONO).unwrap();
                next += 1;
            }
            3..=7 if !nodes.is_empty() => {
                let from = nodes[rng.below(nodes.len())];
                let to = keys[rng.below(keys.len())];
                let before = graph.clone();
                let wire = wire(&graph, from.get(), to.get());
                match graph.connect(wire) {
                    Ok(()) => tally.wires += 1,
                    Err(EditError::Cycle(_) | EditError::DuplicateWire(_)) => {}
                    Err(EditError::PathLatency {
                        wire: named,
                        arrival,
                    }) => {
                        // Refused exactly when the wire would make some arrival pass the budget,
                        // and the arrival named is the largest one it makes.
                        assert_eq!(named, wire);
                        let largest = Relaxation::of(&before, Some((from, to)))
                            .arrivals()
                            .into_values()
                            .max()
                            .unwrap();
                        assert!(largest > MAX);
                        assert_eq!(arrival.get().get(), largest);
                        assert_eq!(graph, before);
                        tally.refused += 1;
                    }
                    Err(other) => panic!("unexpected {other}"),
                }
            }
            8 => {
                let wires: Vec<_> = graph.wires().collect();
                if !wires.is_empty() {
                    assert!(graph.disconnect(wires[rng.below(wires.len())]).unwrap());
                }
            }
            9 if !keys.is_empty() => {
                graph.remove(keys[rng.below(keys.len())]).unwrap();
                tally.removed += 1;
            }
            _ => {}
        }
        let arrivals = Relaxation::of(&graph, None).arrivals();
        assert!(arrivals.values().all(|&a| a <= MAX));
        let found: BTreeMap<NodeKey, usize> = graph
            .arrivals()
            .into_iter()
            .map(|(key, arrival)| (key, arrival.get().get()))
            .collect();
        assert_eq!(found, arrivals);
        verifies(&graph);
    }
    tally
}

#[test]
fn any_sequence_of_accepted_edits_compiles_to_a_plan_verify_accepts() {
    let mut total = Tally::default();
    for seed in 0..12 {
        let tally = run(0x5EED_0000 + seed, 400);
        total.wires += tally.wires;
        total.refused += tally.refused;
        total.refused_node += tally.refused_node;
        total.removed += tally.removed;
    }
    // The run exercises what it claims to: wires are made, some are refused for their arrival,
    // some nodes for their latency, and wires leave again.
    assert!(total.wires > 200, "{} wires", total.wires);
    assert!(total.refused > 20, "{} refused wires", total.refused);
    assert!(
        total.refused_node > 5,
        "{} refused nodes",
        total.refused_node
    );
    assert!(total.removed > 20, "{} removals", total.removed);
}

#[test]
fn the_reference_plan_of_the_diamond_is_accepted_and_one_with_a_delay_past_the_budget_is_not() {
    // The reference compiler is only a witness if it can be refused: lengthen a delay past the
    // budget and `verify` says so.
    let mut graph = Graph::new();
    graph.add_node(key(1), pass(MAX)).unwrap();
    graph.add_node(key(2), pass(0)).unwrap();
    graph.add_node(key(3), pass(0)).unwrap();
    graph.add_output(key(100), ChannelMap::MONO).unwrap();
    graph.connect(wire(&graph, 1, 3)).unwrap();
    graph.connect(wire(&graph, 2, 3)).unwrap();
    graph.connect(wire(&graph, 3, 100)).unwrap();
    verifies(&graph);
    let mut draft = compile(&graph);
    let delay = draft
        .program
        .tasks
        .iter_mut()
        .flat_map(|task| task.operations.iter_mut())
        .find_map(|op| match op {
            Operation::DelayAudio(delay) => Some(delay),
            _ => None,
        })
        .unwrap();
    delay.length = Samples::new(MAX + 1);
    assert!(matches!(
        Plan::verify(&graph, draft).unwrap_err(),
        VerifyError::DelayLength { .. }
    ));
}
