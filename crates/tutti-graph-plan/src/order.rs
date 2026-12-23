//! Ordering: the edges between tasks and their priorities.

use crate::reach::Reach;
use crate::tasks::Dependencies;
use crate::weights::Weights;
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

/// The task graph of `dependencies`: the same tasks, with edges that are the transitive reduction of the edges the
/// data induces between tasks, so a block waits on nothing a path does not already imply, and the priority of a task
/// is the rank of its b-level, the weight of the heaviest path from it to the end. `reach` is the reachability of
/// `dependencies`, which the reduction reaches too.
///
/// No edge is added for the sake of memory, so the critical path of the task graph is the critical path of the data.
pub(crate) fn prioritized_task_graph(
    dependencies: Dependencies,
    reach: &Reach,
    weights: &Weights,
) -> TaskGraph {
    let (tasks, successors) = dependencies.into_indices();
    let reduced = transitive_reduction(&successors, reach);
    let priority = dense_ranks(&heaviest_paths(&tasks, &reduced, weights));
    assemble(tasks, &reduced, priority)
}
