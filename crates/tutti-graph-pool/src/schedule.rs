//! The order and grouping of one block's tasks.

use std::fmt;
use std::ops::Range;

/// A task of a [`Schedule`]: its position in the order the tasks run, counted from 0.
///
/// The caller of `for_each` turns it into work, usually by indexing the tasks it stored in that
/// order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskId(u32);

impl TaskId {
    /// The task numbered `id`.
    #[must_use]
    pub const fn new(id: u32) -> Self {
        Self(id)
    }

    /// The number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A schedule that cannot be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ScheduleError {
    /// The schedule holds more tasks than a `u32` counts.
    #[error("a schedule holds at most u32::MAX tasks")]
    TooManyTasks,
}

/// The stages of one block's tasks.
///
/// The tasks are numbered in the order they run, `0..len`, and a schedule says where each stage
/// ends. Stages run in order and the tasks of one stage are independent; the pool hands the tasks
/// of a stage out in position order, so a caller stores them longest first. A stage is never
/// empty. The pool takes a task only after every task of an earlier stage has finished.
///
/// It is plain data: built on the control side, read on the audio side.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Schedule {
    /// The position one past the last task of each stage, strictly increasing; the last is the
    /// number of tasks.
    stage_ends: Box<[u32]>,
}

impl Schedule {
    /// Builds a schedule from the number of tasks in each stage, in order; an empty stage is
    /// dropped.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::TooManyTasks`] if the stages hold more than `u32::MAX` tasks in all.
    pub fn new(tasks_per_stage: impl IntoIterator<Item = usize>) -> Result<Self, ScheduleError> {
        let mut end = 0u32;
        let mut stage_ends = Vec::new();
        for len in tasks_per_stage {
            let len = u32::try_from(len).map_err(|_| ScheduleError::TooManyTasks)?;
            if len > 0 {
                end = end.checked_add(len).ok_or(ScheduleError::TooManyTasks)?;
                stage_ends.push(end);
            }
        }
        Ok(Self {
            stage_ends: stage_ends.into(),
        })
    }

    /// The number of tasks.
    #[must_use]
    pub fn num_tasks(&self) -> usize {
        self.stage_ends.last().map_or(0, |&end| end as usize)
    }

    /// Whether the schedule holds no task.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.stage_ends.is_empty()
    }

    /// The number of stages.
    #[must_use]
    pub fn num_stages(&self) -> usize {
        self.stage_ends.len()
    }

    /// The positions of the tasks of stage `stage`, or `None` past the last stage.
    #[must_use]
    pub fn tasks_in_stage(&self, stage: usize) -> Option<Range<usize>> {
        let end = *self.stage_ends.get(stage)? as usize;
        let start = stage
            .checked_sub(1)
            .map_or(0, |before| self.stage_ends[before] as usize);
        Some(start..end)
    }

    /// The position of the first task of the stage that task position `index` belongs to: the
    /// number of tasks that must have finished before that task may start. Binary search over
    /// the stage ends, so bounded by the log of the stage count.
    pub(crate) fn stage_start_of(&self, index: u32) -> u32 {
        let stage = self.stage_ends.partition_point(|&end| end <= index);
        stage
            .checked_sub(1)
            .map_or(0, |before| self.stage_ends[before])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_keep_their_order_and_drop_empty_ones() {
        let schedule = Schedule::new([2, 0, 1, 3]).unwrap();
        assert_eq!(schedule.num_tasks(), 6);
        assert_eq!(schedule.num_stages(), 3);
        assert_eq!(schedule.tasks_in_stage(0), Some(0..2));
        assert_eq!(schedule.tasks_in_stage(1), Some(2..3));
        assert_eq!(schedule.tasks_in_stage(2), Some(3..6));
        assert_eq!(schedule.tasks_in_stage(3), None);
    }

    #[test]
    fn stage_start_of_is_the_first_position_of_the_stage() {
        let schedule = Schedule::new([2, 1, 3]).unwrap();
        let starts: Vec<u32> = (0..6).map(|i| schedule.stage_start_of(i)).collect();
        assert_eq!(starts, [0, 0, 2, 3, 3, 3]);
    }

    #[test]
    fn an_empty_schedule_has_no_stage() {
        let schedule = Schedule::new([0, 0]).unwrap();
        assert!(schedule.is_empty());
        assert_eq!(schedule.num_tasks(), 0);
        assert_eq!(schedule.num_stages(), 0);
        assert_eq!(schedule, Schedule::default());
    }

    #[test]
    fn more_tasks_than_a_u32_counts_is_refused() {
        let most = u32::MAX as usize;
        assert_eq!(Schedule::new([most, 1]), Err(ScheduleError::TooManyTasks));
        assert_eq!(Schedule::new([most + 1]), Err(ScheduleError::TooManyTasks));
        assert_eq!(Schedule::new([most]).unwrap().num_tasks(), most);
    }
}
