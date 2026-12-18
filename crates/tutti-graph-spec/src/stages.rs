//! The stage cut of a draft: which of its tasks run in which stage.

use core::ops::Range;

/// The stages of one block's tasks.
///
/// The tasks are numbered in the order they run, `0..num_tasks`, and the stages say where each
/// stage ends. Stages run in order and the tasks of one stage are independent. A stage is never
/// empty. [`Plan::verify`](crate::Plan::verify) checks that the stages count as many tasks as the
/// program holds and that no task reads a value a task of its own or a later stage writes.
///
/// It is plain data. A renderer that runs the tasks on a pool builds the pool's own input from
/// [`tasks_per_stage`](Self::tasks_per_stage).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stages {
    /// The position one past the last task of each stage, strictly increasing; the last is the
    /// number of tasks.
    ends: Box<[u32]>,
}

/// Stages that cannot be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum StagesError {
    /// The stages hold more tasks than a `u32` counts.
    #[error("the stages hold at most u32::MAX tasks")]
    TooManyTasks,
}

impl Stages {
    /// Builds the stages from the number of tasks in each stage, in order; an empty stage is
    /// dropped.
    ///
    /// # Errors
    ///
    /// [`StagesError::TooManyTasks`] if the stages hold more than `u32::MAX` tasks in all.
    pub fn new(tasks_per_stage: impl IntoIterator<Item = usize>) -> Result<Self, StagesError> {
        let mut end = 0u32;
        let mut ends = Vec::new();
        for tasks in tasks_per_stage {
            let tasks = u32::try_from(tasks).map_err(|_| StagesError::TooManyTasks)?;
            if tasks > 0 {
                end = end.checked_add(tasks).ok_or(StagesError::TooManyTasks)?;
                ends.push(end);
            }
        }
        Ok(Self { ends: ends.into() })
    }

    /// The number of tasks.
    #[must_use]
    pub fn num_tasks(&self) -> usize {
        self.ends.last().map_or(0, |&end| end as usize)
    }

    /// Whether the stages hold no task.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    /// The number of stages.
    #[must_use]
    pub fn num_stages(&self) -> usize {
        self.ends.len()
    }

    /// The positions of the tasks of stage `stage`, or `None` past the last stage.
    #[must_use]
    pub fn tasks_in_stage(&self, stage: usize) -> Option<Range<usize>> {
        let end = *self.ends.get(stage)? as usize;
        let start = stage
            .checked_sub(1)
            .map_or(0, |before| self.ends[before] as usize);
        Some(start..end)
    }

    /// The number of tasks in each stage, in order: the argument that rebuilds these stages.
    pub fn tasks_per_stage(&self) -> impl ExactSizeIterator<Item = usize> + '_ {
        (0..self.ends.len()).map(|stage| {
            let start = stage
                .checked_sub(1)
                .map_or(0, |before| self.ends[before] as usize);
            self.ends[stage] as usize - start
        })
    }
}
