//! Ordering: the edges between tasks and their priorities.

use crate::reach::Reach;
use crate::strategy::{Order, Ordered};
use crate::tasks::Dependencies;
use crate::weights::Weights;
use std::borrow::Cow;
use std::collections::BTreeSet;
use tutti_graph_spec::{BitMatrix, Priority, Task, TaskGraph, TaskHandle};

/// A task graph of `tasks` whose edges are `successors` (indices into `tasks`, every edge leading to a higher index)
/// and whose priority is `priority`. The tasks keep their numbers.
fn assemble(tasks: Vec<Task>, successors: &[Vec<usize>], priority: Vec<Priority>) -> TaskGraph {
    let mut before: Vec<Vec<usize>> = vec![Vec::new(); tasks.len()];
    for (from, list) in successors.iter().enumerate() {
        for &to in list {
            before[to].push(from);
        }
    }
    let mut tasks: Vec<Option<Task>> = tasks.into_iter().map(Some).collect();
    TaskGraph::build(|topology| {
        let mut placed: Vec<TaskHandle<'_>> = Vec::with_capacity(tasks.len());
        for (at, slot) in tasks.iter_mut().enumerate() {
            // Every predecessor has a lower index, so it is placed.
            let after = before[at].iter().map(|&from| placed[from]);
            let task = slot.take().expect("each task once");
            placed.push(topology.push(task, priority[at], after));
        }
    })
}

/// The rank of each value among the distinct ones, from 0 for the least.
fn dense_ranks<T: Ord + Copy>(values: &[T]) -> Vec<Priority> {
    let distinct: BTreeSet<T> = values.iter().copied().collect();
    let distinct: Vec<T> = distinct.into_iter().collect();
    values
        .iter()
        .map(|value| {
            let rank = distinct.partition_point(|other| other < value);
            Priority::new(
                u32::try_from(rank)
                    .expect("draft checked that the tasks, no more than the groups, fit a u32"),
            )
        })
        .collect()
}

/// The b-level of each task of `tasks` under `weights`: the weight of the task and of the heaviest path after it, in
/// nanoseconds. A task with a higher b-level is more urgent: the priority of the dataflow strategy is its rank among them.
#[must_use]
pub fn b_levels(tasks: &TaskGraph, weights: &Weights) -> Vec<u128> {
    // Every edge leads to a later task, so one pass from the last task back finds each b-level.
    let mut b_level = vec![0u128; tasks.len()];
    for task in (0..tasks.len()).rev() {
        let after = crate::reach::successors(tasks, task)
            .map(|to| b_level[to])
            .max()
            .unwrap_or(0);
        b_level[task] = weights.task_weight_nanos(&tasks.task_list()[task]) + after;
    }
    b_level
}

/// `successors` without the edges another path implies, over the tasks `reach` covers.
///
/// An edge is implied when another successor of its source leads to its target. A successor that another leads to
/// has a higher number, so one pass in that order finds them.
fn transitive_reduction(successors: &[Vec<usize>], reach: &Reach) -> Vec<Vec<usize>> {
    let mut reduced: Vec<Vec<usize>> = Vec::with_capacity(successors.len());
    let mut covered = BitMatrix::new(1, successors.len());
    for list in successors {
        covered.clear_row(0);
        let mut kept = Vec::new();
        for &to in list {
            if covered.contains(0, to) {
                continue;
            }
            kept.push(to);
            covered.union_row_from(0, reach.table(), to);
        }
        reduced.push(kept);
    }
    reduced
}

/// The weight of each task and of the heaviest path after it, in nanoseconds, over the edges `successors`, every
/// one leading to a higher number: one pass from the last task back finds each.
fn heaviest_paths(tasks: &[Task], successors: &[Vec<usize>], weights: &Weights) -> Vec<u128> {
    let mut heaviest = vec![0u128; tasks.len()];
    for task in (0..tasks.len()).rev() {
        let after = successors[task]
            .iter()
            .map(|&to| heaviest[to])
            .max()
            .unwrap_or(0);
        heaviest[task] = weights.task_weight_nanos(&tasks[task]) + after;
    }
    heaviest
}

/// The order of the dataflow strategy: the edges are the transitive reduction of the edges the data induces between tasks, so a
/// block waits on nothing a path does not already imply, and the priority of a task is the rank of its b-level, the
/// weight of the heaviest path from it to the end.
///
/// No edge is added for the sake of memory, so the critical path of the task graph is the critical path of the data.
#[derive(Clone, Copy, Debug, Default)]
pub struct CriticalPath;

impl Order for CriticalPath {
    fn order<'r>(
        &self,
        dependencies: Dependencies,
        reach: &'r Reach,
        weights: &Weights,
    ) -> Ordered<'r> {
        let (tasks, successors) = dependencies.into_indices();
        let reduced = transitive_reduction(&successors, reach);
        let priority = dense_ranks(&heaviest_paths(&tasks, &reduced, weights));
        // The reduction reaches what the dependencies reach.
        Ordered {
            graph: assemble(tasks, &reduced, priority),
            reach: Cow::Borrowed(reach),
        }
    }
}

/// The order of the staged strategy: stage layering. A task's stage is its longest path in edges from a
/// task with no predecessor, and every task of a stage precedes every task of the next. Within a stage the
/// heaviest task comes first and takes the highest priority.
///
/// The edges are far more than the data needs, so the critical path is the sum of the stage maxima.
#[derive(Clone, Copy, Debug, Default)]
pub struct StageLayers;

impl Order for StageLayers {
    fn order<'r>(
        &self,
        dependencies: Dependencies,
        _: &'r Reach,
        weights: &Weights,
    ) -> Ordered<'r> {
        let (tasks, successors) = dependencies.into_indices();
        let count = tasks.len();
        let layer = longest_path_layers(&successors);
        let mut listed: Vec<usize> = (0..count).collect();
        listed.sort_by(|&left, &right| {
            layer[left]
                .cmp(&layer[right])
                .then(
                    weights
                        .task_weight_nanos(&tasks[right])
                        .cmp(&weights.task_weight_nanos(&tasks[left])),
                )
                .then(tasks[left].head.cmp(&tasks[right].head))
        });
        let edges = stage_edges(&listed, &layer);
        let priority = (0..count)
            .map(|at| {
                Priority::new(
                    u32::try_from(count - at)
                        .expect("draft checked that the tasks, no more than the groups, fit a u32"),
                )
            })
            .collect();
        let tasks = permute(tasks, &listed);
        // The barriers between stages are edges of the graph, so it reaches more than the dependencies do.
        let reach = Reach::new(&edges);
        Ordered {
            graph: assemble(tasks, &edges, priority),
            reach: Cow::Owned(reach),
        }
    }
}

/// The layer of each task: its longest path, in edges, from a task with no predecessor. Every edge leads to a higher
/// number, so one pass in number order finds each longest path.
fn longest_path_layers(successors: &[Vec<usize>]) -> Vec<usize> {
    let mut layer = vec![0usize; successors.len()];
    for task in 0..successors.len() {
        for &to in &successors[task] {
            layer[to] = layer[to].max(layer[task] + 1);
        }
    }
    layer
}

/// The barrier edges between stages, over the tasks numbered by their place in `listed`: each task of a layer leads
/// to every task of the next layer.
fn stage_edges(listed: &[usize], layer: &[usize]) -> Vec<Vec<usize>> {
    let stages = layer.iter().max().map_or(0, |top| top + 1);
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); stages];
    for (at, &task) in listed.iter().enumerate() {
        members[layer[task]].push(at);
    }
    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); listed.len()];
    for pair in members.windows(2) {
        for &from in &pair[0] {
            edges[from] = pair[1].clone();
        }
    }
    edges
}

/// `tasks` in the order of `listed`, which names each task once.
fn permute(tasks: Vec<Task>, listed: &[usize]) -> Vec<Task> {
    let mut slots: Vec<Option<Task>> = tasks.into_iter().map(Some).collect();
    listed
        .iter()
        .map(|&task| slots[task].take().expect("each task once"))
        .collect()
}
