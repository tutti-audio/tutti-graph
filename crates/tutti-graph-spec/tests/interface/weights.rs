//! D46, R70: the weights that order the tasks of a stage.

use crate::fixture::{A, B, MIX, SRC, diamond};
use core::time::Duration;
use tutti_graph_spec::{NodeIndex, NodeKey, Op, Task, TaskId, Weights};

fn micros(n: u64) -> Duration {
    Duration::from_micros(n)
}

#[test]
fn a_node_that_was_never_measured_weighs_more_than_every_measured_time() {
    let weights = Weights::default();
    assert_eq!(weights.get(NodeKey::new(1)), Weights::UNMEASURED);
    let weights = Weights::from_iter([(NodeKey::new(1), micros(35))]);
    assert_eq!(weights.get(NodeKey::new(1)), micros(35));
    assert_eq!(weights.get(NodeKey::new(2)), Weights::UNMEASURED);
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
    assert!(matches!(task.ops[2], Op::Process(_)));
    // The align and the join add nothing to the Process op's weight.
    assert_eq!(
        weights.of_task(
            program,
            &Task::new([task.ops[0].clone(), task.ops[1].clone()])
        ),
        Duration::ZERO
    );
    assert_eq!(
        weights.of_task(program, &Task::new([task.ops[2].clone()])),
        micros(40)
    );
    assert_eq!(weights.of_task(program, task), micros(40));
    // `b` was never measured, so its task is unmeasured.
    let b = program.task(TaskId::new(2)).unwrap();
    assert_eq!(weights.get(B), Weights::UNMEASURED);
    assert_eq!(weights.of_task(program, b), Weights::UNMEASURED);
    // Measured, it weighs its time.
    let weights = Weights::from_iter([
        (SRC, micros(10)),
        (A, micros(20)),
        (MIX, micros(40)),
        (B, micros(7)),
    ]);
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
    assert_eq!(
        Weights::default().of_task(program, task),
        Weights::UNMEASURED
    );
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
        weights.of_task(&plan.program, &Task::new([Op::Process(process)])),
        Weights::UNMEASURED
    );
}
