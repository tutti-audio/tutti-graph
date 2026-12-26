//! The tasks of one run and their order, and the counters the pool counts them down with.

use std::fmt;

use crate::queue::ReadyQueue;
use crate::sync::{AtomicBool, AtomicU32, Ordering, Padded};

/// The number of a task in a [`Schedule`], counted from 0.
///
/// The pool passes it to your closure, which looks up the work, usually in a list of your own.
///
/// # Examples
///
/// ```
/// use tutti_graph_pool::TaskIndex;
///
/// let tasks = ["mix", "limit"];
/// assert_eq!(tasks[TaskIndex::new(1).get() as usize], "limit");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskIndex(u32);

impl TaskIndex {
    /// Creates the index of the task numbered `id`.
    ///
    /// See [`TaskIndex`] for an example.
    #[must_use]
    pub const fn new(id: u32) -> Self {
        Self(id)
    }

    /// Returns the number.
    ///
    /// See [`TaskIndex`] for an example.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for TaskIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// One task, as given to [`Schedule::from_successors`].
///
/// See [`Schedule`] for an example.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ScheduledTask<S> {
    /// How urgent the task is: a higher number is more urgent.
    pub priority: u32,
    /// The tasks that wait for this one: they start only after it has finished.
    pub successors: S,
}

/// The error of building a [`Schedule`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, Hash)]
#[non_exhaustive]
pub enum ScheduleError {
    /// There are more tasks than a `u32` counts.
    #[error("a schedule has at most u32::MAX tasks")]
    TooManyTasks,
    /// There are more "waits for" links than a `u32` counts.
    #[error("a schedule has at most u32::MAX edges")]
    TooManyEdges,
    /// The list of offsets given to [`Schedule::from_offsets`] is malformed: it must start at 0,
    /// never decrease, and end at the number of targets.
    #[error("the successor offsets are not a non-decreasing list from 0 to the number of targets")]
    BadOffsets,
    /// There is not exactly one priority per task.
    #[error("{priorities} priorities for {tasks} tasks")]
    PriorityCount {
        /// The number of tasks.
        tasks: usize,
        /// The number of priorities given.
        priorities: usize,
    },
    /// A task is followed by a task that does not exist.
    #[error("task {task} has a successor {target}, past the last task")]
    TargetOutOfRange {
        /// The task waited for.
        task: u32,
        /// The task named as waiting for it.
        target: u32,
    },
    /// A task waits for itself.
    #[error("task {task} is its own successor")]
    SelfLoop {
        /// The task.
        task: u32,
    },
    /// Some tasks wait for each other in a loop, so none of them could ever start.
    #[error("the edges form a cycle")]
    Cycle,
}

/// A set of tasks and the order they must run in.
///
/// An edge from task `a` to task `b` says that `b` starts only after `a` has finished, and sees
/// everything `a` wrote. The edges must not form a loop. Each task also has a priority: when a
/// thread finishes a task, it goes on with the most urgent of the tasks this made ready.
///
/// Build it once, on an ordinary thread. Running it again and again allocates nothing. It is run by
/// one [`ThreadPool::for_each`](crate::ThreadPool::for_each) at a time.
///
/// Edges are taken as given: one given twice counts twice. Two schedules are equal when their
/// tasks, edges and priorities are.
///
/// A clone has counters of its own, so it can be run while the original is.
///
/// # Examples
///
/// Two tasks that run first, and a third that waits for both:
///
/// ```
/// use tutti_graph_pool::{Schedule, ScheduleError, ScheduledTask, TaskIndex};
///
/// let task = |successors: Vec<TaskIndex>| ScheduledTask { priority: 0, successors };
/// let schedule = Schedule::from_successors([
///     task(vec![TaskIndex::new(2)]),
///     task(vec![TaskIndex::new(2)]),
///     task(vec![]),
/// ])?;
/// assert_eq!((schedule.len(), schedule.edge_count()), (3, 2));
/// assert_eq!(schedule.roots().collect::<Vec<_>>(), [TaskIndex::new(0), TaskIndex::new(1)]);
/// assert_eq!(schedule.predecessor_count(TaskIndex::new(2)), Some(2));
///
/// // A loop is refused.
/// let looped = [task(vec![TaskIndex::new(1)]), task(vec![TaskIndex::new(0)])];
/// assert_eq!(Schedule::from_successors(looped), Err(ScheduleError::Cycle));
/// # Ok::<(), ScheduleError>(())
/// ```
#[derive(Debug)]
pub struct Schedule {
    /// `offsets[t]..offsets[t + 1]` is the range of `targets` that are the successors of task `t`;
    /// one more offset than tasks.
    offsets: Box<[u32]>,
    targets: Box<[u32]>,
    priorities: Box<[u32]>,
    /// The number of predecessors of each task.
    predecessor_counts: Box<[u32]>,
    /// The tasks with no predecessor, in order.
    roots: Box<[u32]>,
    counters: BlockCounters,
}

/// What a block counts with.
///
/// Between blocks `unmet_predecessors` equals `predecessor_counts`, `unfinished_tasks` is 0, the
/// queue is empty and `busy` is false.
#[derive(Debug)]
pub(crate) struct BlockCounters {
    /// The predecessors of each task that have not finished in this block. The thread whose
    /// decrement brings one to 0 owns the task: it stores `predecessor_counts` back, which no other
    /// thread races with, because every predecessor has already decremented.
    unmet_predecessors: Box<[AtomicU32]>,
    /// The tasks not yet finished in this block.
    unfinished_tasks: Padded<AtomicU32>,
    queue: ReadyQueue,
    /// A `for_each` uses the schedule.
    busy: AtomicBool,
}

impl Schedule {
    /// Creates a schedule from the successors of all tasks, packed into one list.
    ///
    /// The successors of task `t` are `targets[offsets[t]..offsets[t + 1]]`, so `offsets` has one
    /// entry more than there are tasks. `priorities` has one entry per task, and higher is more
    /// urgent.
    ///
    /// # Errors
    ///
    /// - [`ScheduleError::TooManyTasks`] for more than `u32::MAX` tasks.
    /// - [`ScheduleError::BadOffsets`] if `offsets` is empty, does not start at 0, decreases, or
    ///   does not end at `targets.len()`.
    /// - [`ScheduleError::PriorityCount`] if `priorities` has the wrong length.
    /// - [`ScheduleError::TargetOutOfRange`] if a target is not a task.
    /// - [`ScheduleError::SelfLoop`] if a task follows itself.
    /// - [`ScheduleError::Cycle`] if tasks wait for each other in a loop.
    ///
    /// # Examples
    ///
    /// Task 0, then task 1:
    ///
    /// ```
    /// use tutti_graph_pool::{Schedule, ScheduleError};
    ///
    /// let schedule = Schedule::from_offsets(&[0, 1, 1], &[1], &[0, 0])?;
    /// assert_eq!(schedule.edge_count(), 1);
    /// assert_eq!(Schedule::from_offsets(&[0], &[], &[5]).unwrap_err(),
    ///     ScheduleError::PriorityCount { tasks: 0, priorities: 1 });
    /// # Ok::<(), ScheduleError>(())
    /// ```
    pub fn from_offsets(
        offsets: &[u32],
        targets: &[u32],
        priorities: &[u32],
    ) -> Result<Self, ScheduleError> {
        Self::build(offsets.into(), targets.into(), priorities.into())
    }

    /// Creates a schedule from one [`ScheduledTask`] per task, in order of their numbers.
    ///
    /// # Errors
    ///
    /// As [`from_offsets`](Self::from_offsets), and [`ScheduleError::TooManyEdges`] for more than
    /// `u32::MAX` edges.
    ///
    /// See [`Schedule`] for an example.
    pub fn from_successors<S>(
        tasks: impl IntoIterator<Item = ScheduledTask<S>>,
    ) -> Result<Self, ScheduleError>
    where
        S: IntoIterator<Item = TaskIndex>,
    {
        let mut offsets = vec![0u32];
        let mut targets = Vec::new();
        let mut priorities = Vec::new();
        for task in tasks {
            priorities.push(task.priority);
            targets.extend(task.successors.into_iter().map(TaskIndex::get));
            offsets.push(u32::try_from(targets.len()).map_err(|_| ScheduleError::TooManyEdges)?);
        }
        Self::build(offsets.into(), targets.into(), priorities.into())
    }

    fn build(
        offsets: Box<[u32]>,
        targets: Box<[u32]>,
        priorities: Box<[u32]>,
    ) -> Result<Self, ScheduleError> {
        let tasks = task_count(offsets.len())?;
        let count = tasks as usize;
        if offsets.first() != Some(&0)
            || !offsets.is_sorted()
            || offsets.last().map(|&end| end as usize) != Some(targets.len())
        {
            return Err(ScheduleError::BadOffsets);
        }
        if priorities.len() != count {
            return Err(ScheduleError::PriorityCount {
                tasks: count,
                priorities: priorities.len(),
            });
        }
        let mut predecessor_counts = vec![0u32; count];
        for task in 0..tasks {
            for &target in successors_in_offsets(&offsets, &targets, task) {
                if target >= tasks {
                    return Err(ScheduleError::TargetOutOfRange { task, target });
                }
                if target == task {
                    return Err(ScheduleError::SelfLoop { task });
                }
                // At most `u32::MAX` edges (the offsets are `u32`), so this cannot overflow.
                if let Some(count) = predecessor_counts.get_mut(target as usize) {
                    *count += 1;
                }
            }
        }
        // Kahn's algorithm: every task is reached from the roots exactly when there is no cycle.
        let mut left = predecessor_counts.clone();
        let roots: Vec<u32> = (0..tasks)
            .filter(|&task| predecessor_counts.get(task as usize) == Some(&0))
            .collect();
        let mut stack = roots.clone();
        let mut reached = 0usize;
        while let Some(task) = stack.pop() {
            reached += 1;
            for &target in successors_in_offsets(&offsets, &targets, task) {
                // Every target is a task (checked above), and a task that is reached has a predecessor left.
                if let Some(count) = left.get_mut(target as usize) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        stack.push(target);
                    }
                }
            }
        }
        if reached != count {
            return Err(ScheduleError::Cycle);
        }
        let counters =
            BlockCounters::new(&predecessor_counts).ok_or(ScheduleError::TooManyTasks)?;
        Ok(Self {
            offsets,
            targets,
            priorities,
            predecessor_counts: predecessor_counts.into(),
            roots: roots.into(),
            counters,
        })
    }

    /// Returns the number of tasks.
    #[must_use]
    pub fn len(&self) -> usize {
        self.predecessor_counts.len()
    }

    /// Returns `true` if there is no task.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.predecessor_counts.is_empty()
    }

    /// Returns the number of edges, which are the "waits for" links.
    #[must_use]
    pub fn edge_count(&self) -> usize {
        self.targets.len()
    }

    /// Returns the tasks that wait for none, in order. They start first.
    pub fn roots(&self) -> impl ExactSizeIterator<Item = TaskIndex> + '_ {
        self.roots.iter().map(|&task| TaskIndex::new(task))
    }

    /// Returns the tasks that wait for `task`, in the order given, or `None` if there is no such
    /// task.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_pool::{Schedule, TaskIndex};
    ///
    /// let schedule = Schedule::from_offsets(&[0, 1, 1], &[1], &[7, 0])?;
    /// let first = TaskIndex::new(0);
    /// assert_eq!(schedule.successors(first).unwrap().collect::<Vec<_>>(), [TaskIndex::new(1)]);
    /// assert_eq!(schedule.priority(first), Some(7));
    /// assert!(schedule.successors(TaskIndex::new(2)).is_none());
    /// # Ok::<(), tutti_graph_pool::ScheduleError>(())
    /// ```
    #[must_use]
    pub fn successors(
        &self,
        task: TaskIndex,
    ) -> Option<impl ExactSizeIterator<Item = TaskIndex> + '_> {
        (task.get() < self.predecessor_counts.len() as u32).then(|| {
            self.successor_slice(task.get())
                .iter()
                .map(|&t| TaskIndex::new(t))
        })
    }

    /// Returns how many edges lead to `task`, or `None` if there is no such task.
    ///
    /// See [`Schedule`] for an example.
    #[must_use]
    pub fn predecessor_count(&self, task: TaskIndex) -> Option<u32> {
        self.predecessor_counts.get(task.get() as usize).copied()
    }

    /// Returns the priority of `task`, or `None` if there is no such task.
    ///
    /// See [`successors`](Self::successors) for an example.
    #[must_use]
    pub fn priority(&self, task: TaskIndex) -> Option<u32> {
        self.priorities.get(task.get() as usize).copied()
    }

    pub(crate) fn successor_slice(&self, task: u32) -> &[u32] {
        successors_in_offsets(&self.offsets, &self.targets, task)
    }

    /// The priority of `task`; 0 for a task the schedule does not have.
    pub(crate) fn priority_of(&self, task: u32) -> u32 {
        self.priorities.get(task as usize).copied().unwrap_or(0)
    }

    /// The predecessors of `task`; 0 for a task the schedule does not have.
    pub(crate) fn predecessor_count_of(&self, task: u32) -> u32 {
        self.predecessor_counts
            .get(task as usize)
            .copied()
            .unwrap_or(0)
    }

    pub(crate) fn roots_slice(&self) -> &[u32] {
        &self.roots
    }

    pub(crate) fn counters(&self) -> &BlockCounters {
        &self.counters
    }
}

/// The successors of `task` in offset form: `targets[offsets[task]..offsets[task + 1]]`, empty for
/// a task past the offsets or a range past the targets.
fn successors_in_offsets<'a>(offsets: &[u32], targets: &'a [u32], task: u32) -> &'a [u32] {
    let index = task as usize;
    match (offsets.get(index), offsets.get(index + 1)) {
        (Some(&start), Some(&end)) => targets
            .get(start as usize..end as usize)
            .unwrap_or_default(),
        _ => &[],
    }
}

/// The number of tasks of a schedule whose offset list has `offsets` entries.
fn task_count(offset_count: usize) -> Result<u32, ScheduleError> {
    let count = offset_count
        .checked_sub(1)
        .ok_or(ScheduleError::BadOffsets)?;
    u32::try_from(count).map_err(|_| ScheduleError::TooManyTasks)
}

impl BlockCounters {
    fn new(predecessor_counts: &[u32]) -> Option<Self> {
        Some(Self {
            unmet_predecessors: predecessor_counts
                .iter()
                .map(|&count| AtomicU32::new(count))
                .collect(),
            unfinished_tasks: Padded(AtomicU32::new(0)),
            queue: ReadyQueue::with_capacity(predecessor_counts.len())?,
            busy: AtomicBool::new(false),
        })
    }

    /// Claims the schedule for one block.
    ///
    /// # Panics
    ///
    /// If another `for_each` uses the schedule.
    pub(crate) fn acquire(&self) {
        assert!(
            !self.busy.swap(true, Ordering::Acquire),
            "a schedule takes one for_each at a time"
        );
    }

    /// Starts the block: `unfinished_tasks` is every task, and the roots are ready. The caller
    /// makes both visible to the workers with the `Release` store that opens the block.
    pub(crate) fn reset(&self, schedule: &Schedule) {
        self.unfinished_tasks
            .0
            .store(schedule.len() as u32, Ordering::Relaxed);
        for &root in schedule.roots_slice() {
            assert!(self.queue.push(root).is_ok(), "a push is never refused");
        }
    }

    /// Ends the block: after a block that aborted, puts every counter back and empties the queue;
    /// then frees the schedule. No thread is inside the block.
    pub(crate) fn release(&self, schedule: &Schedule, aborted: bool) {
        if aborted {
            while self.queue.pop().is_some() {}
            for (task, pending) in self.unmet_predecessors.iter().enumerate() {
                pending.store(
                    schedule.predecessor_count_of(task as u32),
                    Ordering::Relaxed,
                );
            }
            self.unfinished_tasks.0.store(0, Ordering::Relaxed);
        }
        self.busy.store(false, Ordering::Release);
    }

    /// The counter of the predecessors of `task` not yet finished, `None` for a task the schedule
    /// does not have.
    pub(crate) fn unmet_predecessors(&self, task: u32) -> Option<&AtomicU32> {
        self.unmet_predecessors.get(task as usize)
    }

    pub(crate) fn unfinished_tasks(&self) -> &AtomicU32 {
        &self.unfinished_tasks.0
    }

    pub(crate) fn queue(&self) -> &ReadyQueue {
        &self.queue
    }
}

impl Clone for Schedule {
    fn clone(&self) -> Self {
        Self::build(
            self.offsets.clone(),
            self.targets.clone(),
            self.priorities.clone(),
        )
        // A schedule that was built rebuilds; the empty one stands in for a refusal that cannot happen.
        .unwrap_or_default()
    }
}

// Hashes what `eq` compares: the counters of a block are no part of a schedule's value.
impl core::hash::Hash for Schedule {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.offsets.hash(state);
        self.targets.hash(state);
        self.priorities.hash(state);
    }
}

impl PartialEq for Schedule {
    fn eq(&self, other: &Self) -> bool {
        self.offsets == other.offsets
            && self.targets == other.targets
            && self.priorities == other.priorities
    }
}

impl Eq for Schedule {}

impl Default for Schedule {
    /// The schedule with no task.
    #[expect(
        clippy::expect_used,
        reason = "the empty schedule always builds; this is the value `unwrap_or_default` falls back to"
    )]
    fn default() -> Self {
        Self::build(Box::new([0]), Box::new([]), Box::new([])).expect("an empty schedule is valid")
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;

    fn ids(list: &[u32]) -> Vec<TaskIndex> {
        list.iter().map(|&t| TaskIndex::new(t)).collect()
    }

    fn diamond() -> Schedule {
        Schedule::from_offsets(&[0, 2, 3, 4, 4], &[1, 2, 3, 3], &[0, 5, 1, 0]).unwrap()
    }

    #[test]
    fn a_diamond_has_its_required_roots_and_successors() {
        let schedule = diamond();
        assert_eq!(schedule.len(), 4);
        assert_eq!(schedule.edge_count(), 4);
        assert_eq!(schedule.roots().collect::<Vec<_>>(), ids(&[0]));
        let predecessor_counts: Vec<_> = (0..4)
            .map(|t| schedule.predecessor_count(TaskIndex::new(t)))
            .collect();
        assert_eq!(predecessor_counts, [Some(0), Some(1), Some(1), Some(2)]);
        assert_eq!(
            schedule
                .successors(TaskIndex::new(0))
                .unwrap()
                .collect::<Vec<_>>(),
            ids(&[1, 2])
        );
        assert!(schedule.successors(TaskIndex::new(4)).is_none());
        assert_eq!(schedule.priority(TaskIndex::new(1)), Some(5));
        assert_eq!(schedule.priority(TaskIndex::new(9)), None);
    }

    #[test]
    fn the_successor_iterator_form_builds_the_same_schedule_as_the_offset_form() {
        let task = |priority, successors| ScheduledTask {
            priority,
            successors,
        };
        let tasks = [
            task(0, ids(&[1, 2])),
            task(5, ids(&[3])),
            task(1, ids(&[3])),
            task(0, ids(&[])),
        ];
        assert_eq!(Schedule::from_successors(tasks).unwrap(), diamond());
    }

    #[test]
    fn an_empty_schedule_has_no_task_and_no_root() {
        let schedule = Schedule::from_offsets(&[0], &[], &[]).unwrap();
        assert!(schedule.is_empty());
        assert_eq!(schedule.len(), 0);
        assert_eq!(schedule.roots().len(), 0);
        assert_eq!(schedule, Schedule::default());
    }

    #[test]
    fn a_bad_offset_list_is_refused() {
        assert_eq!(
            Schedule::from_offsets(&[], &[], &[]),
            Err(ScheduleError::BadOffsets)
        );
        assert_eq!(
            Schedule::from_offsets(&[1, 1], &[0], &[0]),
            Err(ScheduleError::BadOffsets)
        );
        assert_eq!(
            Schedule::from_offsets(&[0, 2, 1], &[1, 0], &[0, 0]),
            Err(ScheduleError::BadOffsets)
        );
        assert_eq!(
            Schedule::from_offsets(&[0, 1, 1], &[1, 0], &[0, 0]),
            Err(ScheduleError::BadOffsets)
        );
    }

    #[test]
    fn a_wrong_number_of_priorities_is_refused() {
        assert_eq!(
            Schedule::from_offsets(&[0, 0, 0], &[], &[0]),
            Err(ScheduleError::PriorityCount {
                tasks: 2,
                priorities: 1
            })
        );
    }

    #[test]
    fn a_target_past_the_last_task_is_refused() {
        assert_eq!(
            Schedule::from_offsets(&[0, 1, 1], &[2], &[0, 0]),
            Err(ScheduleError::TargetOutOfRange { task: 0, target: 2 })
        );
    }

    #[test]
    fn a_self_loop_is_refused() {
        assert_eq!(
            Schedule::from_offsets(&[0, 0, 1], &[1], &[0, 0]),
            Err(ScheduleError::SelfLoop { task: 1 })
        );
    }

    #[test]
    fn a_cycle_is_refused_also_behind_a_root() {
        // 0 -> 1 -> 2 -> 1
        assert_eq!(
            Schedule::from_offsets(&[0, 1, 2, 3], &[1, 2, 1], &[0, 0, 0]),
            Err(ScheduleError::Cycle)
        );
        // Two tasks that wait for each other: no root at all.
        assert_eq!(
            Schedule::from_offsets(&[0, 1, 2], &[1, 0], &[0, 0]),
            Err(ScheduleError::Cycle)
        );
    }

    #[test]
    fn more_tasks_than_a_u32_counts_is_refused() {
        let most = u32::MAX as usize;
        assert_eq!(task_count(most + 1), Ok(u32::MAX));
        assert_eq!(task_count(most + 2), Err(ScheduleError::TooManyTasks));
        assert_eq!(task_count(0), Err(ScheduleError::BadOffsets));
    }

    #[test]
    fn a_clone_has_counters_of_its_own() {
        let schedule = diamond();
        let copy = schedule.clone();
        assert_eq!(copy, schedule);
        schedule.counters().acquire();
        copy.counters().acquire();
    }

    #[test]
    #[should_panic(expected = "one for_each at a time")]
    fn a_schedule_in_use_is_refused_a_second_claim() {
        let schedule = diamond();
        schedule.counters().acquire();
        schedule.counters().acquire();
    }
}
