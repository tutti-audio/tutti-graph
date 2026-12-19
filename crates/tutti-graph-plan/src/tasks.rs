//! The tasks of a lowered program: the edges between groups, the clusters a strategy cuts them into, and the
//! dependencies between the tasks that result.

use crate::lower::{Group, Lowered};
use crate::reach::topological_order;
use std::collections::BTreeMap;
use tutti_graph_spec::{AudioSignal, EventSignal, Input, NodeKey, Task, ValueId};

/// The edges between the groups of a lowered program: what a [`Cluster`](crate::Cluster) strategy cuts.
///
/// An edge joins a group to another that reads a value it writes, reads an output's value from it, or taps a line
/// it feeds. Two groups have at most one edge between them: a group that reads two values of one writer has one.
#[derive(Clone, Debug)]
pub struct GroupEdges {
    /// For each group, the group at the start of each edge into it, in group order.
    pub feeders: Vec<Vec<usize>>,
    /// For each group, the number of edges out of it.
    pub out_degree: Vec<usize>,
}

/// A value of either signal.
#[derive(Clone, Copy, Debug)]
enum AnyValue {
    Audio(ValueId<AudioSignal>),
    Event(ValueId<EventSignal>),
}

/// The writer group of each value, audio first and then events: one table over `AnyValue`.
struct Writers {
    audio: Vec<usize>,
    events: Vec<usize>,
}

impl Writers {
    fn new(lowered: &Lowered) -> Self {
        let mut writers = Self {
            audio: vec![usize::MAX; lowered.audio.len()],
            events: vec![usize::MAX; lowered.events.len()],
        };
        for (index, group) in lowered.groups.iter().enumerate() {
            for lowered_operation in &group.operations {
                for value in lowered_operation.operation.writes::<AudioSignal>() {
                    writers.audio[value.get() as usize] = index;
                }
                for value in lowered_operation.operation.writes::<EventSignal>() {
                    writers.events[value.get() as usize] = index;
                }
            }
        }
        writers
    }

    fn get(&self, value: AnyValue) -> usize {
        match value {
            AnyValue::Audio(value) => self.audio[value.get() as usize],
            AnyValue::Event(value) => self.events[value.get() as usize],
        }
    }
}

/// Every value a group reads, with a repeat for each read.
fn reads_of(group: &Group) -> Vec<AnyValue> {
    let mut reads = Vec::new();
    for lowered in &group.operations {
        reads.extend(
            lowered
                .operation
                .reads::<AudioSignal>()
                .map(AnyValue::Audio),
        );
        reads.extend(
            lowered
                .operation
                .reads::<EventSignal>()
                .map(AnyValue::Event),
        );
    }
    reads
}

impl GroupEdges {
    /// The edges of `lowered`.
    #[must_use]
    pub fn new(lowered: &Lowered) -> Self {
        let groups = lowered.groups.len();
        let writers = Writers::new(lowered);
        let group_of_node: BTreeMap<NodeKey, usize> = lowered
            .groups
            .iter()
            .enumerate()
            .map(|(index, group)| (group.node, index))
            .collect();
        let mut feeders: Vec<Vec<usize>> = vec![Vec::new(); groups];
        let mut add = |from: usize, to: usize| feeders[to].push(from);
        for (index, group) in lowered.groups.iter().enumerate() {
            for value in reads_of(group) {
                let writer = writers.get(value);
                if writer != index {
                    add(writer, index);
                }
            }
            for lowered_operation in &group.operations {
                for &after in &lowered_operation.after {
                    add(after, index);
                }
            }
        }
        for output in &lowered.outputs {
            if let Input::Value(value) = output.value {
                let index = group_of_node[&output.node];
                let writer = writers.audio[value.get() as usize];
                if writer != index {
                    add(writer, index);
                }
            }
        }
        // A repeat is one edge: the read of each value, each `after` and each output joins the same two groups.
        let mut out_degree = vec![0; groups];
        for list in &mut feeders {
            list.sort_unstable();
            list.dedup();
            for &from in list.iter() {
                out_degree[from] += 1;
            }
        }
        Self {
            feeders,
            out_degree,
        }
    }
}

/// The tasks of a program and the edges between them that its data edges induce, before any strategy orders
/// them: what an [`Order`](crate::Order) strategy turns into a [`TaskGraph`](tutti_graph_spec::TaskGraph).
#[derive(Clone, Debug)]
pub struct Dependencies {
    /// The tasks, each of at least one operation, in a topological order of the edges (Kahn's algorithm, ties by
    /// the order of their first group), so every edge leads to a higher number.
    pub tasks: Vec<Task>,
    /// For each task, the tasks that read what it writes or follow the group that feeds a line it taps, each once,
    /// in task order. Every data edge of the program between two tasks is one of these, so any order that
    /// contains them all is safe; most of them may be implied by others.
    pub successors: Vec<Vec<usize>>,
}

impl Dependencies {
    /// The tasks of `chains`, which partition the groups of `lowered`, and the edges `edges` induces between them.
    /// A cluster that holds no operation (an output with no tap and no sum) is dropped.
    #[must_use]
    pub fn new(lowered: &Lowered, edges: &GroupEdges, chains: &[Vec<usize>]) -> Self {
        let mut task_of_group = vec![usize::MAX; lowered.groups.len()];
        let mut tasks = Vec::new();
        for chain in chains {
            let operations: Vec<_> = chain
                .iter()
                .flat_map(|&member| {
                    lowered.groups[member]
                        .operations
                        .iter()
                        .map(|op| op.operation.clone())
                })
                .collect();
            if operations.is_empty() {
                continue;
            }
            for &member in chain {
                task_of_group[member] = tasks.len();
            }
            tasks.push(Task::new(lowered.groups[chain[0]].node, operations));
        }
        let mut successors = vec![Vec::new(); tasks.len()];
        for (to, feeders) in edges.feeders.iter().enumerate() {
            let to_task = task_of_group[to];
            if to_task == usize::MAX {
                continue;
            }
            for &from in feeders {
                let from_task = task_of_group[from];
                if from_task != usize::MAX && from_task != to_task {
                    successors[from_task].push(to_task);
                }
            }
        }
        for list in &mut successors {
            list.sort_unstable();
            list.dedup();
        }
        Self::numbered(tasks, successors)
    }

    /// `tasks` and `successors` renumbered in a topological order.
    fn numbered(tasks: Vec<Task>, successors: Vec<Vec<usize>>) -> Self {
        let count = tasks.len();
        let listed = topological_order(&successors);
        let mut new_id = vec![0usize; count];
        for (at, &task) in listed.iter().enumerate() {
            new_id[task] = at;
        }
        let mut slots: Vec<Option<Task>> = tasks.into_iter().map(Some).collect();
        let tasks = listed
            .iter()
            .map(|&task| slots[task].take().expect("each task once"))
            .collect();
        let successors = listed
            .iter()
            .map(|&task| {
                let mut list: Vec<usize> = successors[task].iter().map(|&to| new_id[to]).collect();
                list.sort_unstable();
                list
            })
            .collect();
        Self { tasks, successors }
    }
}
