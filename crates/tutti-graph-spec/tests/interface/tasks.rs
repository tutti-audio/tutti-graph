//! The task graph of a draft: tasks, successors in compressed form, counts, priorities, and the addresses of
//! operations.

use crate::fixture::{A, B, M, S, diamond, task_graph};
use tutti_graph_spec::{Operation, Priority, Successors, Task, TaskGraph, TaskId};

#[test]
fn the_diamond_has_four_tasks_and_the_edges_between_its_layers() {
    let (_, draft) = diamond();
    let tasks = &draft.tasks;
    assert_eq!(tasks.len(), 4);
    let sources: Vec<_> = tasks.tasks().map(|(_, task)| task.source).collect();
    assert_eq!(sources, [S, A, B, M]);
    let successors: Vec<Vec<u32>> = (0..4)
        .map(|task| {
            tasks
                .successors()
                .of(TaskId::new(task))
                .iter()
                .map(|t| t.get())
                .collect()
        })
        .collect();
    assert_eq!(successors, [vec![1, 2], vec![3], vec![3], vec![]]);
    assert_eq!(tasks.required(), [0, 1, 1, 2]);
    assert_eq!(tasks.roots().collect::<Vec<_>>(), [TaskId::new(0)]);
}

#[test]
fn the_successors_are_one_offsets_array_and_one_targets_array() {
    let (_, draft) = diamond();
    assert_eq!(draft.tasks.successors().offsets(), [0, 2, 3, 4, 4]);
    let targets: Vec<u32> = draft
        .tasks
        .successors()
        .targets()
        .iter()
        .map(|t| t.get())
        .collect();
    assert_eq!(targets, [1, 2, 3, 3]);
    assert_eq!(draft.tasks.successors().rows(), 4);
    // A task past the last has no successor.
    assert!(draft.tasks.successors().of(TaskId::new(7)).is_empty());
}

#[test]
fn no_task_at_all_is_the_default_and_holds_nothing() {
    let tasks = TaskGraph::default();
    assert!(tasks.is_empty());
    assert_eq!(tasks.operations().count(), 0);
    assert_eq!(tasks.roots().count(), 0);
    assert_eq!(tasks.successors(), &Successors::default());
}

#[test]
fn a_task_and_an_operation_are_found_by_their_address_and_none_past_the_end() {
    let (_, draft) = diamond();
    let tasks = &draft.tasks;
    assert!(tasks.task(TaskId::new(3)).is_some());
    assert!(tasks.task(TaskId::new(4)).is_none());
    let (id, operation) = tasks.operations().nth(5).unwrap();
    assert_eq!((id.task.get(), id.index()), (3, 2));
    assert!(matches!(operation, Operation::SumAudio(_)));
    assert_eq!(tasks.operation(id), Some(operation));
    assert_eq!(tasks.operations().count(), 7);
}

#[test]
fn the_tasks_edges_and_priorities_of_a_task_graph_rebuild_it() {
    let (_, draft) = diamond();
    let tasks = &draft.tasks;
    let edges: Vec<(u32, u32)> = tasks
        .tasks()
        .flat_map(|(from, _)| {
            tasks
                .successors()
                .of(from)
                .iter()
                .map(move |to| (from.get(), to.get()))
        })
        .collect();
    let rebuilt = TaskGraph::build(|graph| {
        let mut placed = Vec::new();
        for (id, task) in tasks.tasks() {
            let after: Vec<_> = edges
                .iter()
                .filter(|&&(_, to)| to == id.get())
                .map(|&(from, _)| placed[from as usize])
                .collect();
            let priority = tasks.priority()[id.index()];
            placed.push(graph.push(
                Task::new(task.source, task.operations.to_vec()),
                priority,
                after,
            ));
        }
    });
    assert_eq!(&rebuilt, tasks);
}

#[test]
fn the_tables_of_a_task_graph_are_derived_from_its_edges() {
    let (_, draft) = diamond();
    let tasks: Vec<Task> = draft
        .tasks
        .tasks()
        .map(|(_, task)| Task::new(task.source, task.operations.to_vec()))
        .collect();
    // 0 leads to 1 and to 2, 1 and 2 lead to 3, and 0 leads to 3 twice: the edge named twice is one edge.
    let graph = TaskGraph::build(|graph| {
        let first = graph.push(tasks[0].clone(), Priority::new(4), []);
        let second = graph.push(tasks[1].clone(), Priority::new(3), [first]);
        let third = graph.push(tasks[2].clone(), Priority::new(2), [first]);
        graph.push(
            tasks[3].clone(),
            Priority::new(1),
            [second, third, first, first],
        );
    });
    assert_eq!(graph.successors().offsets(), [0, 3, 4, 5, 5]);
    let targets: Vec<u32> = graph
        .successors()
        .targets()
        .iter()
        .map(|t| t.get())
        .collect();
    assert_eq!(targets, [1, 2, 3, 3, 3]);
    assert_eq!(graph.required(), [0, 1, 1, 3]);
    assert_eq!(graph.priority().len(), graph.len());
    assert_eq!(graph.roots().collect::<Vec<_>>(), [TaskId::new(0)]);
}

#[test]
fn a_task_graph_counts_each_edge_into_a_task() {
    let (_, draft) = diamond();
    let tasks: Vec<Task> = draft
        .tasks
        .tasks()
        .map(|(_, task)| Task::new(task.source, task.operations.to_vec()))
        .collect();
    // A chain with a shortcut edge: 0 to 1, 1 to 2 and 0 to 2.
    let graph = task_graph(tasks[..3].to_vec(), &[(0, 1), (1, 2), (0, 2)]);
    assert_eq!(graph.required(), [0, 1, 2]);
    assert_eq!(graph.priority()[0], Priority::new(3));
}
