//! D46, R70: the weights that order the tasks of a stage.

use crate::fixture::{A, B, MIX, SRC, diamond};
use core::time::Duration;
use tutti_graph_spec::{NodeIndex, NodeKey, Op, TaskId, Weight, Weights};

fn micros(n: u64) -> Duration {
    Duration::from_micros(n)
}

#[test]
fn a_node_that_was_never_measured_is_heavy() {
    let weights = Weights::new();
    assert!(weights.is_empty());
    assert_eq!(weights.get(NodeKey::new(1)), Weight::Heavy);
    let mut weights = weights;
    assert_eq!(weights.set(NodeKey::new(1), micros(30)), None);
    assert_eq!(weights.set(NodeKey::new(1), micros(35)), Some(micros(30)));
    assert_eq!(weights.get(NodeKey::new(1)), Weight::Measured(micros(35)));
    assert_eq!(weights.get(NodeKey::new(2)), Weight::Heavy);
    assert_eq!(weights.len(), 1);
}

#[test]
fn heavy_sorts_before_every_measured_weight_when_sorted_longest_first() {
    let mut weights = vec![
        Weight::Measured(micros(5)),
        Weight::Heavy,
        Weight::Measured(Duration::MAX),
        Weight::Measured(Duration::ZERO),
        Weight::Heavy,
    ];
    weights.sort_by(|a, b| b.cmp(a));
    assert_eq!(
        weights,
        [
            Weight::Heavy,
            Weight::Heavy,
            Weight::Measured(Duration::MAX),
            Weight::Measured(micros(5)),
            Weight::Measured(Duration::ZERO),
        ]
    );
}

#[test]
fn a_sum_with_an_unmeasured_weight_is_heavy_and_measured_weights_add_and_saturate() {
    let sum = |weights: &[Weight]| -> Weight { weights.iter().copied().sum() };
    assert_eq!(sum(&[]), Weight::NONE);
    assert_eq!(
        sum(&[Weight::Measured(micros(3)), Weight::Measured(micros(4))]),
        Weight::Measured(micros(7))
    );
    assert_eq!(
        sum(&[Weight::Measured(micros(3)), Weight::Heavy, Weight::NONE]),
        Weight::Heavy
    );
    assert_eq!(
        sum(&[Weight::Measured(Duration::MAX), Weight::Measured(micros(1))]),
        Weight::Measured(Duration::MAX)
    );
}

#[test]
fn only_a_process_op_has_a_weight_and_a_task_weighs_the_sum_of_its_ops() {
    let (_, plan) = diamond();
    let program = &plan.program;
    let weights = Weights::from_iter([(SRC, micros(10)), (A, micros(20)), (MIX, micros(40))]);
    // Task 3 is `mix`: an align, a join, then its Process.
    let task = program.task(TaskId::new(3)).unwrap();
    assert!(matches!(task.ops[0], Op::AlignAudio(_)));
    assert!(matches!(task.ops[1], Op::JoinAudio(_)));
    assert_eq!(weights.of_op(program, &task.ops[0]), Weight::NONE);
    assert_eq!(weights.of_op(program, &task.ops[1]), Weight::NONE);
    assert_eq!(
        weights.of_op(program, &task.ops[2]),
        Weight::Measured(micros(40))
    );
    assert_eq!(weights.of_task(program, task), Weight::Measured(micros(40)));
    // `b` was never measured, so its task is heavy.
    let b = program.task(TaskId::new(2)).unwrap();
    assert_eq!(weights.get(B), Weight::Heavy);
    assert_eq!(weights.of_task(program, b), Weight::Heavy);
    // Measured, it weighs its time.
    let mut weights = weights;
    weights.extend([(B, micros(7))]);
    assert_eq!(weights.of_task(program, b), Weight::Measured(micros(7)));
}

#[test]
fn a_process_of_a_node_outside_the_program_is_heavy() {
    let (_, plan) = diamond();
    let Op::Process(process) = &plan.program.tasks[0].ops[0] else {
        unreachable!()
    };
    let mut process = process.clone();
    process.node = NodeIndex::new(99);
    let weights = Weights::from_iter([(SRC, micros(10))]);
    assert_eq!(
        weights.of_op(&plan.program, &Op::Process(process)),
        Weight::Heavy
    );
}
