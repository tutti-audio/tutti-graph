//! D46, R70: the weights that order the tasks of a stage.

use crate::support::diamond;
use core::time::Duration;
use tutti_graph_plan::{Strategy, Weights, compile};
use tutti_graph_spec::{NodeKey, Operation, Task};

fn micros(n: u64) -> Duration {
    Duration::from_micros(n)
}

const S: NodeKey = NodeKey::new(1);
const A: NodeKey = NodeKey::new(2);
const B: NodeKey = NodeKey::new(3);
const M: NodeKey = NodeKey::new(4);

#[test]
fn a_node_that_was_never_measured_weighs_more_than_every_measured_time() {
    let weights = Weights::default();
    assert_eq!(weights.get(S), Weights::UNMEASURED);
    let weights = Weights::from_iter([(S, micros(35))]);
    assert_eq!(weights.get(S), micros(35));
    assert_eq!(weights.get(A), Weights::UNMEASURED);
    assert!(Weights::UNMEASURED > Duration::from_secs(u64::MAX / 2));
}

/// The task with the head `head` of the diamond's plan.
fn task_of(head: NodeKey) -> Task {
    let plan = compile(
        &diamond(),
        &tutti_graph_spec::Lifetimes::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    plan.draft()
        .tasks
        .tasks()
        .map(|(_, task)| task)
        .find(|task| task.head == head)
        .unwrap()
        .clone()
}

#[test]
fn only_a_process_operation_has_a_weight_and_a_task_weighs_the_sum_of_its_operations() {
    let weights = Weights::from_iter([(S, micros(10)), (A, micros(20)), (M, micros(40))]);
    let task = task_of(M);
    let delays_and_sum: Vec<Operation> = task
        .operations
        .iter()
        .filter(|operation| !matches!(operation, Operation::Call(_)))
        .cloned()
        .collect();
    assert_eq!(delays_and_sum.len(), 3);
    assert_eq!(
        weights.task_weight(&Task::new(M, delays_and_sum)),
        Duration::ZERO
    );
    assert_eq!(weights.task_weight(&task), micros(40));
    // B was never measured, so its task is unmeasured.
    assert_eq!(weights.task_weight(&task_of(B)), Weights::UNMEASURED);
    let weights = Weights::from_iter([
        (S, micros(10)),
        (A, micros(20)),
        (M, micros(40)),
        (B, micros(7)),
    ]);
    assert_eq!(weights.task_weight(&task_of(B)), micros(7));
}

#[test]
fn a_task_with_an_unmeasured_operation_is_unmeasured_and_measured_operations_add() {
    let chain = Task::new(
        S,
        task_of(S)
            .operations
            .iter()
            .chain(task_of(A).operations.iter())
            .cloned(),
    );
    let weights = Weights::from_iter([(S, micros(10)), (A, micros(20))]);
    assert_eq!(weights.task_weight(&chain), micros(30));
    // A sum past `Duration::MAX` saturates to the unmeasured weight and never wraps or panics.
    let weights = Weights::from_iter([(S, Duration::MAX), (A, micros(1))]);
    assert_eq!(weights.task_weight(&chain), Weights::UNMEASURED);
    let weights = Weights::from_iter([(S, micros(10))]);
    assert_eq!(weights.task_weight(&chain), Weights::UNMEASURED);
}

#[test]
fn a_weight_changes_the_priorities_and_no_task_edge_or_offset() {
    let topology = diamond();
    let base = compile(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    let heavy_b = Weights::from_iter([
        (S, micros(1)),
        (A, micros(1)),
        (B, micros(50)),
        (M, micros(1)),
    ]);
    let heavy_a = Weights::from_iter([
        (S, micros(1)),
        (A, micros(50)),
        (B, micros(1)),
        (M, micros(1)),
    ]);
    let plan_b = compile(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        &heavy_b,
        &Strategy::default(),
    )
    .unwrap();
    let plan_a = compile(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        &heavy_a,
        &Strategy::default(),
    )
    .unwrap();
    // The tasks are S, A, B, M in that order; the priority of A and B is the rank of its b-level, higher first.
    let ranks = |plan: &tutti_graph_spec::Plan| -> Vec<u32> {
        plan.draft()
            .tasks
            .priority()
            .iter()
            .map(|p| p.get())
            .collect()
    };
    assert_eq!(
        ranks(&base)[1],
        ranks(&base)[2],
        "unmeasured tasks tie: a path of equal length"
    );
    assert!(
        ranks(&plan_b)[2] > ranks(&plan_b)[1],
        "the heavier task is more urgent"
    );
    assert!(ranks(&plan_a)[1] > ranks(&plan_a)[2]);
    // S heads the heaviest path in each, M ends it.
    assert_eq!(ranks(&plan_b)[0], 3);
    assert_eq!(ranks(&plan_b)[3], 0);
    for plan in [&plan_a, &plan_b] {
        assert_eq!(base.draft().storage, plan.draft().storage);
        assert_eq!(
            crate::support::successor_lists(&base.draft().tasks),
            crate::support::successor_lists(&plan.draft().tasks)
        );
        assert_eq!(
            base.draft().tasks.in_degrees(),
            plan.draft().tasks.in_degrees()
        );
    }
    let (a, b) = (&base.draft().program, &plan_b.draft().program);
    assert_eq!(
        (&a.audio, &a.events, &a.outputs),
        (&b.audio, &b.events, &b.outputs)
    );
    // The lines are the graph's, so the weights change none of them.
    assert_eq!(base.audio_lines(), plan_b.audio_lines());
    assert_eq!(base.event_lines(), plan_b.event_lines());
}

#[test]
fn the_staged_strategy_lists_the_heavier_task_of_a_stage_first() {
    let topology = diamond();
    let heavy_b = Weights::from_iter([
        (S, micros(1)),
        (A, micros(1)),
        (B, micros(50)),
        (M, micros(1)),
    ]);
    let sources = |weights: &Weights| -> Vec<u64> {
        compile(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            weights,
            &Strategy::staged(),
        )
        .unwrap()
        .draft()
        .tasks
        .tasks()
        .map(|(_, task)| task.head.get())
        .collect()
    };
    assert_eq!(
        sources(&Weights::default()),
        [1, 2, 3, 4],
        "unmeasured tasks tie, the lower head first"
    );
    assert_eq!(
        sources(&heavy_b),
        [1, 3, 2, 4],
        "the heavier task is listed first"
    );
}
