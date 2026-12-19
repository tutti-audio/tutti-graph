//! The strategies against each other: the dataflow strategy uses no more audio memory than the staged strategy, keeps the critical
//! path of the data, and makes the edges, priorities and offsets the design says.

use crate::support::{Readings, Rng, diamond, mixed_graph, random_graph};
use core::time::Duration;
use std::collections::BTreeMap;
use tutti_graph_plan::{BestFit, MaximalChains, StageLayers, Strategy, Weights, b_levels, compile};
use tutti_graph_spec::{
    AudioLineSource, Operation, OperationId, Plan, SignalKind, TaskGraph, TaskId, Topology,
};

fn stats(topology: &Topology, strategy: &Strategy) -> Readings {
    Readings::new(
        &compile(
            topology,
            &tutti_graph_spec::Lifetimes::new(),
            &Weights::default(),
            strategy,
        )
        .unwrap(),
    )
}

fn random_weights(topology: &Topology, seed: u64) -> Weights {
    let mut rng = Rng(seed * 31 + 7);
    topology
        .nodes()
        .map(|(node, _)| (node, Duration::from_micros(1 + rng.below(60))))
        .collect()
}

/// The dataflow strategy reuses memory along the order of the data and adds no edge for it, so it uses no more than the staged strategy
/// wherever the staged strategy's layers add no ordering the data lacks: the diamond, and graphs that are pipelines between one
/// source and one mixer. On a random DAG with many unrelated tasks the staged strategy's layers order them, and that order
/// buys memory at the price of the critical path: `where_the_staged_strategy_uses_less_memory_it_has_paid_with_ordering`.
#[test]
fn dataflow_uses_no_more_audio_memory_than_the_staged_strategy_on_the_diamond_and_on_random_pipelines()
 {
    let diamond = diamond();
    let (dataflow, staged) = (
        stats(&diamond, &Strategy::default()).audio_arena_planes,
        stats(&diamond, &Strategy::staged()).audio_arena_planes,
    );
    assert_eq!((staged, dataflow), (4 * 2, 3 * 2));
    let (mut total_dataflow, mut total_staged, mut fewer) = (0, 0, 0);
    for seed in 1..=60u64 {
        let topology = mixed_graph(seed, 1 + seed % 5, 2 + seed % 5);
        let (dataflow, staged) = (
            stats(&topology, &Strategy::default()).audio_arena_planes,
            stats(&topology, &Strategy::staged()).audio_arena_planes,
        );
        assert!(
            dataflow <= staged,
            "seed {seed}: {dataflow} against {staged}"
        );
        total_dataflow += dataflow;
        total_staged += staged;
        fewer += usize::from(dataflow < staged);
    }
    assert_eq!(
        fewer, 60,
        "the dataflow strategy uses fewer planes on every pipeline"
    );
    assert!(total_dataflow < total_staged);
}

#[test]
fn dataflow_uses_fewer_bytes_on_graphs_of_mixed_channel_counts() {
    let mut fewer = 0;
    for seed in 1..=30u64 {
        let topology = mixed_graph(seed, 2 + seed % 4, 5);
        let dataflow = stats(&topology, &Strategy::default()).audio_arena_planes * size_of::<f32>();
        let staged = stats(&topology, &Strategy::staged()).audio_arena_planes * size_of::<f32>();
        assert!(
            dataflow <= staged,
            "seed {seed}: {dataflow} bytes against {staged}"
        );
        fewer += usize::from(dataflow < staged);
    }
    assert!(fewer >= 1, "no graph used fewer bytes");
}

/// The tasks, the edges `E` induces between them and the data edges between operations, from the draft alone.
struct Data {
    /// Each operation's weight in nanoseconds: a `NodeCall` weighs its node, the rest nothing.
    weight: Vec<u128>,
    /// The successors of each operation in `D`.
    edges: Vec<Vec<usize>>,
    /// The task of each operation.
    task_of: Vec<usize>,
}

fn data_of(plan: &Plan, weights: &Weights) -> Data {
    let tasks = &plan.draft().tasks;
    let ids: Vec<(OperationId, &Operation)> = tasks.operations().collect();
    let index_of: BTreeMap<OperationId, usize> = ids
        .iter()
        .enumerate()
        .map(|(i, (id, _))| (*id, i))
        .collect();
    let mut writer_audio = BTreeMap::new();
    let mut writer_event = BTreeMap::new();
    let mut process_of = BTreeMap::new();
    let mut sum_of = BTreeMap::new();
    for (i, (_, operation)) in ids.iter().enumerate() {
        for value in operation.writes::<tutti_graph_spec::AudioSignal>() {
            writer_audio.insert(value, i);
        }
        for value in operation.writes::<tutti_graph_spec::EventSignal>() {
            writer_event.insert(value, i);
        }
        match operation {
            Operation::Call(process) => {
                process_of.insert(process.node, i);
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
                    AudioLineSource::Source(port) => process_of[&port.node],
                    AudioLineSource::Output(output) => sum_of[&output],
                };
                edges[feeder].push(i);
            }
            Operation::DelayEvents(delay) => edges[process_of[&delay.line.node]].push(i),
            _ => {}
        }
    }
    let weight = ids
        .iter()
        .map(|(_, operation)| match operation {
            Operation::Call(process) => weights.get(process.node).as_nanos(),
            _ => 0,
        })
        .collect();
    let task_of = ids.iter().map(|(id, _)| id.task.index()).collect();
    let _ = index_of;
    Data {
        weight,
        edges,
        task_of,
    }
}

/// The weight of the heaviest path of a DAG given its successor lists and node weights.
fn heaviest_path(weight: &[u128], edges: &[Vec<usize>]) -> u128 {
    fn from(node: usize, weight: &[u128], edges: &[Vec<usize>], memo: &mut [Option<u128>]) -> u128 {
        if let Some(known) = memo[node] {
            return known;
        }
        let after = edges[node]
            .iter()
            .map(|&next| from(next, weight, edges, memo))
            .max()
            .unwrap_or(0);
        memo[node] = Some(weight[node] + after);
        weight[node] + after
    }
    let mut memo = vec![None; weight.len()];
    (0..weight.len())
        .map(|node| from(node, weight, edges, &mut memo))
        .max()
        .unwrap_or(0)
}

fn task_lists(tasks: &TaskGraph) -> Vec<Vec<usize>> {
    tasks
        .tasks()
        .map(|(id, _)| tasks.successors(id).iter().map(|t| t.index()).collect())
        .collect()
}

fn task_weights(plan: &Plan, weights: &Weights) -> Vec<u128> {
    plan.draft()
        .tasks
        .tasks()
        .map(|(_, task)| weights.task_weight_nanos(task))
        .collect()
}

/// The edges the data induces between the tasks of `plan`: one for each pair of tasks with a data edge between them.
fn induced_task_edges(plan: &Plan, data: &Data) -> Vec<Vec<usize>> {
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
    let mut staged_longer = 0;
    for seed in 1..=120u64 {
        let topology = random_graph(seed, 3 + seed % 40, 1 + seed % 3);
        let weights = random_weights(&topology, seed);
        let dataflow = compile(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            &weights,
            &Strategy::default(),
        )
        .unwrap();
        let data = data_of(&dataflow, &weights);
        let of_tasks = heaviest_path(
            &task_weights(&dataflow, &weights),
            &task_lists(&dataflow.draft().tasks),
        );
        let between_tasks = heaviest_path(
            &task_weights(&dataflow, &weights),
            &induced_task_edges(&dataflow, &data),
        );
        assert_eq!(of_tasks, between_tasks, "seed {seed}");
        let of_operations = heaviest_path(&data.weight, &data.edges);
        assert_eq!(of_tasks, of_operations, "seed {seed}");
        // The staged strategy's layers add edges the data does not need, so its path is never shorter than the dataflow strategy's.
        let staged = compile(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            &weights,
            &Strategy::staged(),
        )
        .unwrap();
        let of_staged = heaviest_path(
            &task_weights(&staged, &weights),
            &task_lists(&staged.draft().tasks),
        );
        assert!(of_staged >= of_tasks, "seed {seed}");
        staged_longer += usize::from(of_staged > of_tasks);
    }
    assert!(staged_longer > 0, "the layers never cost any path");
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
            &Strategy::default(),
        )
        .unwrap();
        let data = data_of(&plan, &Weights::default());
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
        let lists = task_lists(&plan.draft().tasks);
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
        let plan = compile(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            &weights,
            &Strategy::default(),
        )
        .unwrap();
        let tasks = &plan.draft().tasks;
        let own = task_weights(&plan, &weights);
        let lists = task_lists(tasks);
        let mut b_level = vec![None; lists.len()];
        fn level(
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
                .map(|&next| level(next, own, lists, memo))
                .max()
                .unwrap_or(0);
            memo[node] = Some(own[node] + after);
            own[node] + after
        }
        let levels: Vec<u128> = (0..lists.len())
            .map(|node| level(node, &own, &lists, &mut b_level))
            .collect();
        assert_eq!(b_levels(tasks, &weights), levels, "seed {seed}");
        for a in 0..levels.len() {
            for b in 0..levels.len() {
                assert_eq!(
                    levels[a].cmp(&levels[b]),
                    tasks.priority()[a].cmp(&tasks.priority()[b]),
                    "seed {seed}: tasks {a} and {b}"
                );
            }
        }
    }
}

#[test]
fn the_staged_strategy_puts_every_task_of_a_stage_before_every_task_of_the_next() {
    for seed in 1..=60u64 {
        let topology = random_graph(seed, 3 + seed % 40, 1 + seed % 3);
        let plan = compile(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            &Weights::default(),
            &Strategy::staged(),
        )
        .unwrap();
        let tasks = &plan.draft().tasks;
        let lists = task_lists(tasks);
        // Stage of a task: the longest path into it, in edges.
        let mut stage = vec![0usize; lists.len()];
        for task in 0..lists.len() {
            // The tasks are listed stage by stage, so a task's predecessors come before it.
            for &to in &lists[task] {
                assert!(to > task, "seed {seed}: the edge {task} to {to} goes back");
                stage[to] = stage[to].max(stage[task] + 1);
            }
        }
        for a in 0..lists.len() {
            for b in 0..lists.len() {
                assert_eq!(
                    lists[a].contains(&b),
                    stage[b] == stage[a] + 1,
                    "seed {seed}: tasks {a} and {b}"
                );
            }
        }
        let _ = TaskId::new(0);
    }
}

/// An offset is a plain number in the arena: nothing in the plan names a size class.
#[test]
fn the_placement_of_each_strategy_is_offsets_in_one_arena() {
    let topology = mixed_graph(5, 3, 5);
    for strategy in [Strategy::default(), Strategy::staged()] {
        let plan = compile(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            &Weights::default(),
            &strategy,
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
}

/// The audio values of a plan, each with the places its writer and readers are at, and whether an output reads it.
struct Live {
    len: usize,
    writer: (usize, usize),
    uses: Vec<(usize, usize)>,
    pinned: bool,
}

fn live_values(plan: &Plan) -> Vec<Live> {
    let draft = plan.draft();
    let mut values: Vec<Live> = draft
        .program
        .audio
        .iter()
        .map(|width| Live {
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
fn closure(lists: &[Vec<usize>]) -> Vec<Vec<bool>> {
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
    let reach = closure(&task_lists(&plan.draft().tasks));
    let before = |(task, position): (usize, usize), (other, at): (usize, usize)| {
        if task == other {
            position < at
        } else {
            reach[task][other]
        }
    };
    let freed = |x: &Live, y: &Live| !x.pinned && x.uses.iter().all(|&use_| before(use_, y.writer));
    let n = values.len();
    let conflict: Vec<Vec<bool>> = (0..n)
        .map(|a| {
            (0..n)
                .map(|b| a != b && !freed(&values[a], &values[b]) && !freed(&values[b], &values[a]))
                .collect()
        })
        .collect();
    fn grow(
        current: usize,
        candidates: Vec<usize>,
        values: &[Live],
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
            grow(current + values[c].len, rest, values, conflict, best);
        }
    }
    let mut best = 0;
    grow(0, (0..n).collect(), &values, &conflict, &mut best);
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
            &Strategy::default(),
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

#[test]
fn where_the_staged_strategy_uses_less_memory_it_has_paid_with_ordering() {
    let (mut less, mut free, mut paid) = (0, 0, 0);
    for seed in 1..=200u64 {
        let topology = random_graph(seed, 3 + seed % 40, 1 + seed % 3);
        let weights = random_weights(&topology, seed);
        let dataflow = compile(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            &weights,
            &Strategy::default(),
        )
        .unwrap();
        let staged = compile(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            &weights,
            &Strategy::staged(),
        )
        .unwrap();
        if staged.draft().storage.audio.len >= dataflow.draft().storage.audio.len {
            continue;
        }
        less += 1;
        let path = |plan: &Plan| {
            heaviest_path(
                &task_weights(plan, &weights),
                &task_lists(&plan.draft().tasks),
            )
        };
        if path(&staged) == path(&dataflow) {
            free += 1;
        } else {
            paid += 1;
        }
    }
    // The memory is bought with ordering that the data does not need: on almost all of them the path is longer.
    assert!(paid > free && free + paid == less);
}

/// Best-fit placement assumes only that the task graph is a task graph, so it makes a plan over the stage
/// design's order too.
#[test]
fn best_fit_makes_a_plan_over_the_stage_order() {
    for seed in 1..=120u64 {
        let topology = random_graph(seed, 3 + seed % 40, 1 + seed % 3);
        let weights = random_weights(&topology, seed);
        compile(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            &weights,
            &Strategy::new(MaximalChains, StageLayers, BestFit),
        )
        .unwrap_or_else(|error| panic!("seed {seed}: {error}"));
    }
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
    let a = Declaration::builder()
        .audio_output(map)
        .audio_output(map)
        .build()
        .unwrap();
    let b = Declaration::builder()
        .audio_input(map)
        .audio_input(map)
        .audio_output(map)
        .build()
        .unwrap();
    let [a_first, a_second] = a.audio_outputs().indices().unwrap();
    let [b_first, b_second] = b.audio_inputs().indices().unwrap();
    let [b_out] = b.audio_outputs().indices().unwrap();
    let mut topology = Topology::new();
    topology.add_node(NodeKey::new(1), a).unwrap();
    topology.add_node(NodeKey::new(2), b).unwrap();
    let out = topology.add_output(NodeKey::new(3), map).unwrap();
    let k = NodeKey::new;
    for wire in [
        Wire::audio(Port::new(k(1), a_first), Port::new(k(2), b_first)),
        Wire::audio(Port::new(k(1), a_second), Port::new(k(2), b_second)),
        Wire::audio(Port::new(k(2), b_out), out),
    ] {
        topology.connect(wire).unwrap();
    }
    let plan = compile(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    assert_eq!(plan.draft().tasks.len(), 1);
}

/// Two values ordered only by a stage barrier share memory under `StageLayers` and `BestFit`.
///
/// Mono nodes, so every value is one plane. `S1 -> N1 -> O1` is one task `X` (each group has one edge in and one
/// out), whose value `x` (S1's output) is written and read inside it. `S2` feeds both `N2` and the output `O3`, so
/// it is a task `Z` of its own, and `N2 -> O2` is a task `Y`. `X` and `Z` have no edge in: stage 0. `Y` follows
/// `Z`: stage 1. There is no path of edges from `X` to `Y`, but the barrier puts every task of stage 0 before it.
/// The values are `x`, `n1` (read by output `O1`), `z` (read by `O3`) and `y` (read by `O2`): the three the outputs
/// read are never reused, `x` is free once `X` is done, and `Y` writes `y` after that, only by the barrier. So the
/// arena has 3 planes with the barrier counted, and 4 where only the data edges order tasks.
#[test]
fn a_stage_barrier_orders_values_for_placement() {
    use tutti_buffers::ChannelMap;
    use tutti_graph_node::Declaration;
    use tutti_graph_plan::{MaximalChains, StageLayers};
    use tutti_graph_spec::{NodeKey, Port, Wire};

    let map = ChannelMap::MONO;
    let source = || Declaration::builder().audio_output(map).build().unwrap();
    let through = || {
        Declaration::builder()
            .audio_input(map)
            .audio_output(map)
            .build()
            .unwrap()
    };
    let (s1, n1, s2, n2) = (source(), through(), source(), through());
    let [s1_out] = s1.audio_outputs().indices().unwrap();
    let [n1_in] = n1.audio_inputs().indices().unwrap();
    let [n1_out] = n1.audio_outputs().indices().unwrap();
    let [s2_out] = s2.audio_outputs().indices().unwrap();
    let [n2_in] = n2.audio_inputs().indices().unwrap();
    let [n2_out] = n2.audio_outputs().indices().unwrap();
    let mut topology = Topology::new();
    let k = NodeKey::new;
    for (key, declaration) in [(1, s1), (2, n1), (3, s2), (4, n2)] {
        topology.add_node(k(key), declaration).unwrap();
    }
    let o1 = topology.add_output(k(5), map).unwrap();
    let o2 = topology.add_output(k(6), map).unwrap();
    let o3 = topology.add_output(k(7), map).unwrap();
    for wire in [
        Wire::audio(Port::new(k(1), s1_out), Port::new(k(2), n1_in)),
        Wire::audio(Port::new(k(2), n1_out), o1),
        Wire::audio(Port::new(k(3), s2_out), Port::new(k(4), n2_in)),
        Wire::audio(Port::new(k(3), s2_out), o3),
        Wire::audio(Port::new(k(4), n2_out), o2),
    ] {
        topology.connect(wire).unwrap();
    }
    let staged = Strategy::new(MaximalChains, StageLayers, BestFit);
    assert_eq!(stats(&topology, &staged).audio_arena_planes, 3);
    assert_eq!(stats(&topology, &Strategy::default()).audio_arena_planes, 4);
}
