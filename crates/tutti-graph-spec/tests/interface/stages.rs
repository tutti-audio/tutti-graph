//! The stage cut of a draft: the tasks of each stage, in the order they run.

use tutti_graph_spec::{Stages, StagesError};

#[test]
fn stages_keep_their_order_and_drop_empty_ones() {
    let stages = Stages::new([2, 0, 1, 3]).unwrap();
    assert_eq!(stages.num_tasks(), 6);
    assert_eq!(stages.num_stages(), 3);
    assert_eq!(stages.tasks_in_stage(0), Some(0..2));
    assert_eq!(stages.tasks_in_stage(1), Some(2..3));
    assert_eq!(stages.tasks_in_stage(2), Some(3..6));
    assert_eq!(stages.tasks_in_stage(3), None);
}

#[test]
fn no_stage_at_all_is_the_default_and_holds_no_task() {
    let stages = Stages::new([0, 0]).unwrap();
    assert!(stages.is_empty());
    assert_eq!(stages.num_tasks(), 0);
    assert_eq!(stages.num_stages(), 0);
    assert_eq!(stages, Stages::default());
    assert_eq!(stages.tasks_per_stage().len(), 0);
}

#[test]
fn the_tasks_per_stage_rebuild_the_same_stages() {
    let stages = Stages::new([2, 0, 1, 3]).unwrap();
    assert_eq!(stages.tasks_per_stage().collect::<Vec<_>>(), [2, 1, 3]);
    assert_eq!(Stages::new(stages.tasks_per_stage()).unwrap(), stages);
}

#[test]
fn more_tasks_than_a_u32_counts_is_refused() {
    let most = u32::MAX as usize;
    assert_eq!(Stages::new([most, 1]), Err(StagesError::TooManyTasks));
    assert_eq!(Stages::new([most + 1]), Err(StagesError::TooManyTasks));
    assert_eq!(Stages::new([most]).unwrap().num_tasks(), most);
}
