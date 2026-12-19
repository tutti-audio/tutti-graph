//! The tasks of a lowered program: the edges between groups, the clusters a strategy cuts them into, and the
//! dependencies between the tasks that result.

use crate::lower::{GroupId, Lowering, NodeGroup};
use crate::reach::topological_order;
use std::collections::BTreeMap;
use tutti_graph_spec::{AudioSignal, EventSignal, Input, NodeKey, Task, TaskId, ValueId};

/// The edges between the groups of a lowered program: what a [`Cluster`](crate::Cluster) strategy cuts.
///
/// An edge joins a group to another that reads a value it writes, reads an output's value from it, or delays a line
/// it feeds. Two groups have at most one edge between them: a group that reads two values of one writer has one.
#[derive(Clone, Debug)]
pub struct GroupEdges {
    /// For each group, the group at the start of each edge into it, in group order.
    pub feeders: Vec<Vec<GroupId>>,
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
    audio: Vec<Option<GroupId>>,
    events: Vec<Option<GroupId>>,
}

impl Writers {
    fn new(lowering: &Lowering) -> Self {
        let mut writers = Self {
            audio: vec![None; lowering.audio_widths.len()],
            events: vec![None; lowering.event_rates.len()],
        };
        for (index, group) in lowering.groups.iter().enumerate() {
            for group_operation in &group.operations {
                for value in group_operation.operation.writes::<AudioSignal>() {
                    writers.audio[value.get() as usize] = Some(GroupId::new(index));
                }
                for value in group_operation.operation.writes::<EventSignal>() {
                    writers.events[value.get() as usize] = Some(GroupId::new(index));
                }
            }
        }
        writers
    }

    /// The group that writes `value`.
    fn get(&self, value: AnyValue) -> GroupId {
        match value {
            AnyValue::Audio(value) => self.audio[value.get() as usize],
            AnyValue::Event(value) => self.events[value.get() as usize],
        }
        .expect("every value has a writer")
    }
}

/// Every value a group reads, with a repeat for each read.
fn reads_of(group: &NodeGroup) -> Vec<AnyValue> {
    let mut reads = Vec::new();
    for group_operation in &group.operations {
        reads.extend(
            group_operation
                .operation
                .reads::<AudioSignal>()
                .map(AnyValue::Audio),
        );
        reads.extend(
            group_operation
                .operation
                .reads::<EventSignal>()
                .map(AnyValue::Event),
        );
    }
    reads
}

impl GroupEdges {
    /// The edges of `lowering`.
    #[must_use]
    pub fn new(lowering: &Lowering) -> Self {
        let groups = lowering.groups.len();
        let writers = Writers::new(lowering);
        let group_of_node: BTreeMap<NodeKey, GroupId> = lowering
            .groups
            .iter()
            .enumerate()
            .map(|(index, group)| (group.node, GroupId::new(index)))
            .collect();
        let mut feeders: Vec<Vec<GroupId>> = vec![Vec::new(); groups];
        let mut add = |from: GroupId, to: GroupId| feeders[to.index()].push(from);
        for (index, group) in lowering.groups.iter().enumerate() {
            let index = GroupId::new(index);
            for value in reads_of(group) {
                let writer = writers.get(value);
                if writer != index {
                    add(writer, index);
                }
            }
            for group_operation in &group.operations {
                for &after in &group_operation.waits_for {
                    add(after, index);
                }
            }
        }
        for output in &lowering.outputs {
            if let Input::Value(value) = output.value {
                let index = group_of_node[&output.node];
                let writer = writers.get(AnyValue::Audio(value));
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
                out_degree[from.index()] += 1;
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
    /// For each task, the tasks that read what it writes or follow the group that feeds a line it delays, each once,
    /// in task order. Every data edge of the program between two tasks is one of these, so any order that
    /// contains them all is safe; most of them may be implied by others.
    pub successors: Vec<Vec<TaskId>>,
}

impl Dependencies {
    /// The tasks of `chains`, which partition the groups of `lowering`, and the edges `edges` induces between them.
    /// A cluster that holds no operation (an output with no delay and no sum) is dropped.
    #[must_use]
    pub fn new(lowering: &Lowering, edges: &GroupEdges, chains: &[Vec<GroupId>]) -> Self {
        let mut task_of_group: Vec<Option<usize>> = vec![None; lowering.groups.len()];
        let mut tasks = Vec::new();
        for chain in chains {
            let operations: Vec<_> = chain
                .iter()
                .flat_map(|&member| {
                    lowering.groups[member.index()]
                        .operations
                        .iter()
                        .map(|op| op.operation.clone())
                })
                .collect();
            if operations.is_empty() {
                continue;
            }
            for &member in chain {
                task_of_group[member.index()] = Some(tasks.len());
            }
            tasks.push(Task::new(
                lowering.groups[chain[0].index()].node,
                operations,
            ));
        }
        let mut successors = vec![Vec::new(); tasks.len()];
        for (to, feeders) in edges.feeders.iter().enumerate() {
            let Some(to_task) = task_of_group[to] else {
                continue;
            };
            for &from in feeders {
                if let Some(from_task) = task_of_group[from.index()]
                    && from_task != to_task
                {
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
        let renumbered: Vec<Vec<usize>> = listed
            .iter()
            .map(|&task| {
                let mut list: Vec<usize> = successors[task].iter().map(|&to| new_id[to]).collect();
                list.sort_unstable();
                list
            })
            .collect();
        let successors = renumbered
            .into_iter()
            .map(|list| list.into_iter().map(task_id).collect())
            .collect();
        Self { tasks, successors }
    }

    /// The tasks and, for each, the positions of its successors.
    pub(crate) fn into_indices(self) -> (Vec<Task>, Vec<Vec<usize>>) {
        let successors = self.successors_by_index();
        (self.tasks, successors)
    }

    /// For each task, the positions of its successors.
    pub(crate) fn successors_by_index(&self) -> Vec<Vec<usize>> {
        self.successors
            .iter()
            .map(|list| list.iter().map(|task| task.index()).collect())
            .collect()
    }
}

/// The id of the task at position `index`: the compiler's tasks are no more than its groups, which `compile`
/// checks fit a `u32`.
fn task_id(index: usize) -> TaskId {
    TaskId::new(u32::try_from(index).expect("compile checked that the groups fit a u32"))
}
