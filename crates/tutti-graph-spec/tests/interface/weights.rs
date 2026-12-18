//! D46, R70: the weights that order the tasks of a stage.

use crate::fixture::{A, B, MIX, SRC, diamond};
use core::time::Duration;
use tutti_graph_spec::{NodeIndex, NodeKey, Op, Task, TaskId, Weights};

fn micros(n: u64) -> Duration {
    Duration::from_micros(n)
}

#[test]
fn a_node_that_was_never_measured_weighs_more_than_every_measured_time() {
    let weights = Weights::new();
    assert!(weights.is_empty());
    assert_eq!(weights.get(NodeKey::new(1)), Weights::UNMEASURED);
    let mut weights = weights;
    assert_eq!(weights.set(NodeKey::new(1), micros(30)), None);
    assert_eq!(weights.set(NodeKey::new(1), micros(35)), Some(micros(30)));
    assert_eq!(weights.get(NodeKey::new(1)), micros(35));
    assert_eq!(weights.get(NodeKey::new(2)), Weights::UNMEASURED);
    assert_eq!(weights.len(), 1);
    // Longest first, an unmeasured node comes before a measured one, however long.
    let measured = Duration::from_secs(u64::MAX / 2);
    assert!(Weights::UNMEASURED > measured);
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
    assert_eq!(weights.of_op(program, &task.ops[0]), Duration::ZERO);
    assert_eq!(weights.of_op(program, &task.ops[1]), Duration::ZERO);
    assert_eq!(weights.of_op(program, &task.ops[2]), micros(40));
    assert_eq!(weights.of_task(program, task), micros(40));
    // `b` was never measured, so its task is unmeasured.
    let b = program.task(TaskId::new(2)).unwrap();
    assert_eq!(weights.get(B), Weights::UNMEASURED);
    assert_eq!(weights.of_task(program, b), Weights::UNMEASURED);
    // Measured, it weighs its time.
    let mut weights = weights;
    weights.extend([(B, micros(7))]);
    assert_eq!(weights.of_task(program, b), micros(7));
}

#[test]
fn a_task_with_an_unmeasured_op_is_unmeasured_and_measured_ops_add() {
    let (_, plan) = diamond();
    let program = &plan.program;
    // Task 3 holds an align, a join and the Process of `mix`.
    let task = program.task(TaskId::new(3)).unwrap();
    let weights = Weights::from_iter([(MIX, micros(40))]);
    assert_eq!(weights.of_task(program, task), micros(40));
    // A task of two nodes weighs their sum; a sum past `Duration::MAX` saturates to the
    // unmeasured weight and never wraps or panics.
    let chain = Task::new([
        program.tasks[0].ops[0].clone(),
        program.tasks[1].ops[0].clone(),
    ]);
    let weights = Weights::from_iter([(SRC, micros(10)), (A, micros(20))]);
    assert_eq!(weights.of_task(program, &chain), micros(30));
    let weights = Weights::from_iter([(SRC, Duration::MAX), (A, micros(1))]);
    assert_eq!(weights.of_task(program, &chain), Weights::UNMEASURED);
    let weights = Weights::from_iter([(SRC, micros(10))]);
    assert_eq!(weights.of_task(program, &chain), Weights::UNMEASURED);
    assert_eq!(Weights::new().of_task(program, task), Weights::UNMEASURED);
}

#[test]
fn a_process_of_a_node_outside_the_program_is_unmeasured() {
    let (_, plan) = diamond();
    let Op::Process(process) = &plan.program.tasks[0].ops[0] else {
        unreachable!()
    };
    let mut process = process.clone();
    process.node = NodeIndex::new(99);
    let weights = Weights::from_iter([(SRC, micros(10))]);
    assert_eq!(
        weights.of_op(&plan.program, &Op::Process(process)),
        Weights::UNMEASURED
    );
}
