//! The order and grouping of one block's tasks.

use core::fmt;

/// A task of a [`Schedule`]: its number in the program's task list.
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

/// The tasks of one block, in stage order.
///
/// Stages run in order and the tasks of one stage are independent; within a stage the tasks are
/// listed in the order they are handed out, longest first. A stage is never empty. A task starts
/// only after every task of an earlier stage has finished.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Schedule {
    tasks: Box<[TaskId]>,
    /// The position in `tasks` of the first task of each stage, strictly increasing.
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
    pub fn stages(&self) -> usize {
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
}
