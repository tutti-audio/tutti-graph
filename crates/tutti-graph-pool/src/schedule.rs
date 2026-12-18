//! The order and grouping of one block's tasks.

use std::fmt;

/// A task of a [`Schedule`]: a number the caller of `for_each` turns into work.
///
/// The pool never reads the number; two tasks of one schedule may share one only if the caller's
/// closure means them to.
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

impl From<TaskId> for u32 {
    fn from(task: TaskId) -> Self {
        task.0
    }
}

impl From<u32> for TaskId {
    fn from(id: u32) -> Self {
        Self(id)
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

/// The tasks of one block, in stage order.
///
/// Stages run in order and the tasks of one stage are independent; within a stage the tasks are
/// listed in the order the pool hands them out, so a caller lists them longest first. A stage is
/// never empty. The pool takes a task only after every task of an earlier stage has finished.
///
/// It is plain data: built on the control side, read on the audio side.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Schedule {
    tasks: Box<[TaskId]>,
    /// The index in `tasks` of the first task of each stage, strictly increasing.
    stage_starts: Box<[u32]>,
}

impl Schedule {
    /// Builds a schedule from its stages, in order; an empty stage is dropped.
    ///
    /// # Errors
    ///
    /// [`ScheduleError::TooManyTasks`] if the stages hold more than `u32::MAX` tasks in all.
    pub fn new<S, T>(stages: S) -> Result<Self, ScheduleError>
    where
        S: IntoIterator<Item = T>,
        T: IntoIterator<Item = TaskId>,
    {
        let mut tasks = Vec::new();
        let mut stage_starts = Vec::new();
        for stage in stages {
            let start = tasks.len();
            tasks.extend(stage);
            if tasks.len() > start {
                stage_starts.push(u32::try_from(start).map_err(|_| ScheduleError::TooManyTasks)?);
            }
        }
        u32::try_from(tasks.len()).map_err(|_| ScheduleError::TooManyTasks)?;
        Ok(Self {
            tasks: tasks.into(),
            stage_starts: stage_starts.into(),
        })
    }

    /// The number of tasks.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tasks.len()
    }

    /// Whether the schedule holds no task.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    /// The number of stages.
    #[must_use]
    pub fn num_stages(&self) -> usize {
        self.stage_starts.len()
    }

    /// The tasks of every stage, in schedule order.
    #[must_use]
    pub fn tasks(&self) -> &[TaskId] {
        &self.tasks
    }

    /// The tasks of stage `stage`, or `None` past the last stage.
    #[must_use]
    pub fn stage(&self, stage: usize) -> Option<&[TaskId]> {
        let start = *self.stage_starts.get(stage)? as usize;
        let end = self
            .stage_starts
            .get(stage + 1)
            .map_or(self.tasks.len(), |&next| next as usize);
        self.tasks.get(start..end)
    }

    /// The task at schedule position `index`; the pool only asks below [`len`](Self::len).
    pub(crate) fn task(&self, index: u32) -> TaskId {
        self.tasks[index as usize]
    }

    /// The position of the first task of the stage that task position `index` belongs to: the
    /// number of tasks that must have finished before that task may start. Binary search over
    /// the stage starts, so bounded by the log of the stage count.
    pub(crate) fn stage_start_of(&self, index: u32) -> u32 {
        let stage = self.stage_starts.partition_point(|&start| start <= index);
        self.stage_starts[stage - 1]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(ids: &[u32]) -> Vec<TaskId> {
        ids.iter().map(|&id| TaskId::new(id)).collect()
    }

    #[test]
    fn stages_keep_their_order_and_drop_empty_ones() {
        let schedule = Schedule::new([ids(&[5, 4]), ids(&[]), ids(&[9]), ids(&[1, 2, 3])]).unwrap();
        assert_eq!(schedule.len(), 6);
        assert_eq!(schedule.num_stages(), 3);
        assert_eq!(schedule.stage(0), Some(ids(&[5, 4]).as_slice()));
        assert_eq!(schedule.stage(1), Some(ids(&[9]).as_slice()));
        assert_eq!(schedule.stage(2), Some(ids(&[1, 2, 3]).as_slice()));
        assert_eq!(schedule.stage(3), None);
        assert_eq!(schedule.tasks(), ids(&[5, 4, 9, 1, 2, 3]).as_slice());
    }

    #[test]
    fn stage_start_of_is_the_first_position_of_the_stage() {
        let schedule = Schedule::new([ids(&[0, 1]), ids(&[2]), ids(&[3, 4, 5])]).unwrap();
        let starts: Vec<u32> = (0..6).map(|i| schedule.stage_start_of(i)).collect();
        assert_eq!(starts, [0, 0, 2, 3, 3, 3]);
    }

    #[test]
    fn an_empty_schedule_has_no_stage() {
        let schedule = Schedule::new(Vec::<Vec<TaskId>>::new()).unwrap();
        assert!(schedule.is_empty());
        assert_eq!(schedule.num_stages(), 0);
        assert_eq!(schedule, Schedule::default());
    }
}
