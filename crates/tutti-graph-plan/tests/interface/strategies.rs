//! The compiler's one strategy: it keeps the critical path of the data, and makes the edges, priorities and offsets the
//! design says.

use crate::support::{Rng, random_graph};
use core::time::Duration;
use std::collections::BTreeMap;
use tutti_graph_plan::{Weights, compile};
use tutti_graph_spec::{
    AudioLineSource, Operation, OperationId, Plan, SignalKind, TaskGraph, Topology,
};

fn random_weights(topology: &Topology, seed: u64) -> Weights {
    let mut rng = Rng(seed * 31 + 7);
    topology
        .nodes()
        .map(|(node, _)| (node, Duration::from_micros(1 + rng.below(60))))
        .collect()
}

/// The tasks, the edges `E` induces between them and the data edges between operations, from the draft alone.
struct DataGraph {
    /// Each operation's weight in nanoseconds: a `NodeCall` weighs its node, the rest nothing.
    weight: Vec<u128>,
    /// The successors of each operation in `D`.
    edges: Vec<Vec<usize>>,
    /// The task of each operation.
    task_of: Vec<usize>,
}

fn data_graph(plan: &Plan, weights: &Weights) -> DataGraph {
    let tasks = &plan.draft().tasks;
    let ids: Vec<(OperationId, &Operation)> = tasks.operations().collect();
    let index_of: BTreeMap<OperationId, usize> = ids
        .iter()
        .enumerate()
        .map(|(i, (id, _))| (*id, i))
        .collect();
    let mut writer_audio = BTreeMap::new();
    let mut writer_event = BTreeMap::new();
    let mut call_operations = BTreeMap::new();
    let mut sum_of = BTreeMap::new();
    for (i, (_, operation)) in ids.iter().enumerate() {
        for value in operation.writes::<tutti_graph_spec::AudioSignal>() {
            writer_audio.insert(value, i);
        }
        for value in operation.writes::<tutti_graph_spec::EventSignal>() {
            writer_event.insert(value, i);
        }
        match operation {
            Operation::Call(call) => {
                call_operations.insert(call.node, i);
            }
            Operation::SumAudio(sum) => {
                sum_of.insert(sum.port.node, i);
            }
            _ => {}
        }
    }
    let mut edges = vec![Vec::new(); ids.len()];
    for (i, (_, operation)) in ids.iter().enumerate() {
        for value in operation.reads::<tutti_graph_spec::AudioSignal>() {
            edges[writer_audio[&value]].push(i);
        }
        for value in operation.reads::<tutti_graph_spec::EventSignal>() {
            edges[writer_event[&value]].push(i);
        }
        match operation {
            Operation::DelayAudio(delay) => {
                // A source's line is fed by its node's call, an output's line by the sum into it.
                let feeder = match delay.line {
                    AudioLineSource::Source(port) => call_operations[&port.node],
                    AudioLineSource::Output(output) => sum_of[&output],
                };
                edges[feeder].push(i);
            }
            Operation::DelayEvents(delay) => edges[call_operations[&delay.line.node]].push(i),
            _ => {}
        }
    }
    let weight = ids
        .iter()
        .map(|(_, operation)| match operation {
            Operation::Call(call) => weights.get(call.node).as_nanos(),
            _ => 0,
        })
        .collect();
    let task_of = ids.iter().map(|(id, _)| id.task.index()).collect();
    let _ = index_of;
    DataGraph {
        weight,
        edges,
        task_of,
    }
}

/// The weight of the heaviest path of a DAG given its successor lists and node weights.
fn heaviest_path(weight: &[u128], edges: &[Vec<usize>]) -> u128 {
    fn path_weight_from(
        node: usize,
        weight: &[u128],
        edges: &[Vec<usize>],
        memo: &mut [Option<u128>],
    ) -> u128 {
        if let Some(known) = memo[node] {
            return known;
        }
        let after = edges[node]
            .iter()
            .map(|&next| path_weight_from(next, weight, edges, memo))
            .max()
            .unwrap_or(0);
        memo[node] = Some(weight[node] + after);
        weight[node] + after
    }
    let mut memo = vec![None; weight.len()];
    (0..weight.len())
        .map(|node| path_weight_from(node, weight, edges, &mut memo))
        .max()
        .unwrap_or(0)
}

fn successor_indices(tasks: &TaskGraph) -> Vec<Vec<usize>> {
    tasks
        .tasks()
        .map(|(id, _)| tasks.successors(id).iter().map(|t| t.index()).collect())
        .collect()
}

fn task_weights(plan: &Plan, weights: &Weights) -> Vec<u128> {
    plan.draft()
        .tasks
        .tasks()
        .map(|(_, task)| {
            task.operations
                .iter()
                .map(|operation| match operation {
                    Operation::Call(call) => weights.get(call.node).as_nanos(),
                    _ => 0,
                })
                .sum()
        })
        .collect()
}

/// The edges the data induces between the tasks of `plan`: one for each pair of tasks with a data edge between them.
fn induced_task_edges(plan: &Plan, data: &DataGraph) -> Vec<Vec<usize>> {
    let mut induced = vec![Vec::new(); plan.draft().tasks.len()];
    for (from, list) in data.edges.iter().enumerate() {
        for &to in list {
            let (a, b) = (data.task_of[from], data.task_of[to]);
            if a != b && !induced[a].contains(&b) {
                induced[a].push(b);
            }
        }
    }
    induced
}

/// No edge is added for the sake of memory, and a delay several tasks read is at the end of its feeder's task, so no
/// reader waits for more than the feeder: the critical path of the task graph is the critical path of the data
/// edges between its tasks, whatever the transitive reduction dropped, and it is the critical path of the operations
/// themselves.
#[test]
fn the_critical_path_of_dataflow_is_the_critical_path_of_the_operations() {
    for seed in 1..=120u64 {
        let topology = random_graph(seed, 3 + seed % 40, 1 + seed % 3);
        let weights = random_weights(&topology, seed);
        let dataflow = compile(&topology, &tutti_graph_spec::Lifetimes::new(), &weights).unwrap();
        let data = data_graph(&dataflow, &weights);
        let of_tasks = heaviest_path(
            &task_weights(&dataflow, &weights),
            &successor_indices(&dataflow.draft().tasks),
        );
        let between_tasks = heaviest_path(
            &task_weights(&dataflow, &weights),
            &induced_task_edges(&dataflow, &data),
        );
        assert_eq!(of_tasks, between_tasks, "seed {seed}");
        let of_operations = heaviest_path(&data.weight, &data.edges);
        assert_eq!(of_tasks, of_operations, "seed {seed}");
    }
}

/// Whether `to` is reachable from `from` over `lists`, not using the edge `skip`.
fn reaches(lists: &[Vec<usize>], from: usize, to: usize, skip: (usize, usize)) -> bool {
    let mut seen = vec![false; lists.len()];
    let mut stack = vec![from];
    while let Some(node) = stack.pop() {
        for &next in &lists[node] {
            if (node, next) == skip || seen[next] {
                continue;
            }
            if next == to {
                return true;
            }
            seen[next] = true;
            stack.push(next);
        }
    }
    false
}

#[test]
fn the_task_edges_of_dataflow_are_the_transitive_reduction_of_the_edges_the_data_induces() {
    for seed in 1..=120u64 {
        let topology = random_graph(seed, 3 + seed % 40, 1 + seed % 3);
        let plan = compile(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            &Weights::default(),
        )
        .unwrap();
        let data = data_graph(&plan, &Weights::default());
        let tasks = plan.draft().tasks.len();
        // The edges the data induces between tasks.
        let mut induced = vec![Vec::new(); tasks];
        for (from, list) in data.edges.iter().enumerate() {
            for &to in list {
                let (a, b) = (data.task_of[from], data.task_of[to]);
                if a != b && !induced[a].contains(&b) {
                    induced[a].push(b);
                }
            }
        }
        let lists = successor_indices(&plan.draft().tasks);
        for task in 0..tasks {
            // Every induced edge is a path of the task graph.
            for &to in &induced[task] {
                assert!(
                    lists[task].contains(&to) || reaches(&lists, task, to, (usize::MAX, 0)),
                    "seed {seed}: the edge {task} to {to} of the data is not ordered"
                );
            }
            // Every edge of the task graph is induced, and no other path implies it.
            for &to in &lists[task] {
                assert!(
                    induced[task].contains(&to),
                    "seed {seed}: an edge nothing needs"
                );
                assert!(
                    !reaches(&lists, task, to, (task, to)),
                    "seed {seed}: the edge {task} to {to} is implied by a path"
                );
            }
        }
    }
}

#[test]
fn the_priority_of_a_task_is_the_rank_of_its_b_level() {
    for seed in 1..=60u64 {
        let topology = random_graph(seed, 3 + seed % 40, 1 + seed % 3);
        let weights = random_weights(&topology, seed);
        let plan = compile(&topology, &tutti_graph_spec::Lifetimes::new(), &weights).unwrap();
        let tasks = &plan.draft().tasks;
        let own = task_weights(&plan, &weights);
        let lists = successor_indices(tasks);
        let mut b_level = vec![None; lists.len()];
        fn b_level_of(
            node: usize,
            own: &[u128],
            lists: &[Vec<usize>],
            memo: &mut [Option<u128>],
        ) -> u128 {
            if let Some(known) = memo[node] {
                return known;
            }
            let after = lists[node]
                .iter()
                .map(|&next| b_level_of(next, own, lists, memo))
                .max()
                .unwrap_or(0);
            memo[node] = Some(own[node] + after);
            own[node] + after
        }
        let levels: Vec<u128> = (0..lists.len())
            .map(|node| b_level_of(node, &own, &lists, &mut b_level))
            .collect();
        for a in 0..levels.len() {
            for b in 0..levels.len() {
                assert_eq!(
                    levels[a].cmp(&levels[b]),
                    tasks.priorities()[a].cmp(&tasks.priorities()[b]),
                    "seed {seed}: tasks {a} and {b}"
                );
            }
        }
    }
}

/// An offset is a plain number in the arena: nothing in the plan names a size class.
#[test]
fn the_placement_is_offsets_in_one_arena() {
    let topology = crate::support::mixed_graph(5, 3, 5);
    let plan = compile(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        &Weights::default(),
    )
    .unwrap();
    let storage = &plan.draft().storage;
    for (offset, width) in storage
        .audio
        .offsets
        .iter()
        .zip(plan.draft().program.audio.iter())
    {
        assert!(*offset as usize + width.count() <= storage.audio.len as usize);
    }
    assert_eq!(
        tutti_graph_spec::AudioSignal::SIGNAL,
        tutti_graph_spec::Signal::Audio
    );
}

/// The audio values of a plan, each with the places its writer and readers are at, and whether an output reads it.
struct LiveValue {
    len: usize,
    writer: (usize, usize),
    uses: Vec<(usize, usize)>,
    pinned: bool,
}

fn live_values(plan: &Plan) -> Vec<LiveValue> {
    let draft = plan.draft();
    let mut values: Vec<LiveValue> = draft
        .program
        .audio
        .iter()
        .map(|width| LiveValue {
            len: width.count(),
            writer: (0, 0),
            uses: Vec::new(),
            pinned: false,
        })
        .collect();
    for (id, operation) in draft.tasks.operations() {
        let place = (id.task.index(), id.index() as usize);
        for value in operation.writes::<tutti_graph_spec::AudioSignal>() {
            values[value.get() as usize].writer = place;
            values[value.get() as usize].uses.push(place);
        }
        for value in operation.reads::<tutti_graph_spec::AudioSignal>() {
            values[value.get() as usize].uses.push(place);
        }
    }
    for output in draft.program.outputs.iter() {
        if let tutti_graph_spec::Input::Value(value) = output.value {
            values[value.get() as usize].pinned = true;
        }
    }
    values
}

/// The tasks each task leads to, transitively, as a matrix.
fn transitive_closure(lists: &[Vec<usize>]) -> Vec<Vec<bool>> {
    let count = lists.len();
    let mut reach = vec![vec![false; count]; count];
    for (from, row) in reach.iter_mut().enumerate() {
        let mut stack = vec![from];
        while let Some(node) = stack.pop() {
            for &next in &lists[node] {
                if !row[next] {
                    row[next] = true;
                    stack.push(next);
                }
            }
        }
    }
    reach
}

/// The most memory that values take together when none is freed before another is written: the lower bound of any placement under the
/// task graph of `plan`. Exact, by branch and bound over the conflict graph: for small graphs.
fn heaviest_antichain(plan: &Plan) -> usize {
    let values = live_values(plan);
    let reach = transitive_closure(&successor_indices(&plan.draft().tasks));
    let before = |(task, position): (usize, usize), (other, at): (usize, usize)| {
        if task == other {
            position < at
        } else {
            reach[task][other]
        }
    };
    let freed = |x: &LiveValue, y: &LiveValue| {
        !x.pinned && x.uses.iter().all(|&use_| before(use_, y.writer))
    };
    let n = values.len();
    let conflict: Vec<Vec<bool>> = (0..n)
        .map(|a| {
            (0..n)
                .map(|b| a != b && !freed(&values[a], &values[b]) && !freed(&values[b], &values[a]))
                .collect()
        })
        .collect();
    fn extend_clique(
        current: usize,
        candidates: Vec<usize>,
        values: &[LiveValue],
        conflict: &[Vec<bool>],
        best: &mut usize,
    ) {
        *best = (*best).max(current);
        let bound: usize = candidates.iter().map(|&c| values[c].len).sum();
        if current + bound <= *best {
            return;
        }
        for (k, &c) in candidates.iter().enumerate() {
            let rest: Vec<usize> = candidates[k + 1..]
                .iter()
                .copied()
                .filter(|&o| conflict[c][o])
                .collect();
            extend_clique(current + values[c].len, rest, values, conflict, best);
        }
    }
    let mut best = 0;
    extend_clique(0, (0..n).collect(), &values, &conflict, &mut best);
    best
}

#[test]
fn the_arena_of_dataflow_is_never_below_the_lower_bound_and_is_near_it() {
    let (mut exact, mut total, mut over_bound, mut bound_sum) = (0, 0, 0, 0);
    for seed in 1..=100u64 {
        let topology = random_graph(seed, 3 + seed % 14, 1 + seed % 3);
        let plan = compile(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            &Weights::default(),
        )
        .unwrap();
        let bound = heaviest_antichain(&plan);
        let arena = plan.draft().storage.audio.len as usize;
        assert!(
            arena >= bound,
            "seed {seed}: arena {arena} under the bound {bound}"
        );
        exact += usize::from(arena == bound);
        over_bound += arena - bound;
        bound_sum += bound;
        total += 1;
    }
    // R30: the dataflow strategy meets the exact bound on at least 98 of the 100 graphs, and is near it on the rest.
    assert_eq!(total, 100);
    assert!(exact >= 98, "exact on {exact} of {total}");
    assert!(
        over_bound * 100 <= bound_sum,
        "{over_bound} planes over a bound of {bound_sum}"
    );
}

/// Two wires from one node into the next are one edge between them, so the two nodes are one task.
///
/// The graph is `A -> B -> Out`, A's two outputs wired to B's two inputs. The groups are A, B and Out; the edges
/// between them are A->B (once, whatever the number of wires) and B->Out. Each group has at most one edge in and
/// one out, so the maximal chain is `A, B, Out`: one task. With the wires counted, A would have two edges out and
/// B two in, which cut the chain after A and leave two tasks.
#[test]
fn two_wires_between_the_same_two_nodes_do_not_cut_a_chain() {
    use tutti_buffers::ChannelMap;
    use tutti_graph_node::Declaration;
    use tutti_graph_spec::{NodeKey, Port, Wire};

    let map = ChannelMap::MONO;
    let mut a = Declaration::new();
    a.audio_output(map);
    a.audio_output(map);
    let mut declaration = Declaration::new();
    declaration.audio_input(map);
    declaration.audio_input(map);
    declaration.audio_output(map);
    let [a_first, a_second] = a.audio_outputs().indices().unwrap();
    let [b_first, b_second] = declaration.audio_inputs().indices().unwrap();
    let [b_out] = declaration.audio_outputs().indices().unwrap();
    let mut topology = Topology::new();
    topology.add_node(NodeKey::new(1), a).unwrap();
    topology.add_node(NodeKey::new(2), declaration).unwrap();
    let out = topology.add_output(NodeKey::new(3), map).unwrap();
    let key = NodeKey::new;
    for wire in [
        Wire::audio(Port::new(key(1), a_first), Port::new(key(2), b_first)),
        Wire::audio(Port::new(key(1), a_second), Port::new(key(2), b_second)),
        Wire::audio(Port::new(key(2), b_out), out),
    ] {
        topology.connect(wire).unwrap();
    }
    let plan = compile(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        &Weights::default(),
    )
    .unwrap();
    assert_eq!(plan.draft().tasks.len(), 1);
}
