//! The task graph of a draft: the tasks, the order they must run in, and how urgent each is.

use crate::program::Operation;
use crate::wire::NodeKey;
use core::fmt;
use core::marker::PhantomData;

/// A task: a chain of operations that one thread executes without a break.
///
/// The `source` is the node or output at the head of the chain; it names the task in errors and breaks
/// ties when a compiler orders tasks of equal weight.
///
/// The struct is `#[non_exhaustive]`: it is made with [`new`](Self::new).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Task {
    /// The source vertex: the node or output at the head of the chain.
    pub source: NodeKey,
    /// The operations in the order they run.
    pub operations: Box<[Operation]>,
}

impl Task {
    /// A task headed by `source`, of the `operations` in the order they run.
    #[must_use]
    pub fn new(source: NodeKey, operations: impl IntoIterator<Item = Operation>) -> Self {
        Self {
            source,
            operations: operations.into_iter().collect(),
        }
    }
}

/// A task of a [`TaskGraph`]: its position in the graph's list of tasks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskId(u32);

impl TaskId {
    /// The task at position `index`.
    #[must_use]
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    /// The position.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// The position as an index.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "task {}", self.0)
    }
}

/// How urgent a task is: a higher rank runs first when several tasks are ready.
///
/// It is a hint to the executor. It never changes what a block computes, so no check reads its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Priority(u32);

impl Priority {
    /// The priority of rank `rank`.
    #[must_use]
    pub const fn new(rank: u32) -> Self {
        Self(rank)
    }

    /// The rank.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

/// The successors of every task in compressed form: one array of offsets and one of targets.
///
/// The successors of task `t` are `targets[offsets[t]..offsets[t + 1]]`, so `offsets` has one entry more than
/// there are tasks. A table is made only by a [`TaskGraph`], which derives it from the edges, so it is consistent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Successors {
    offsets: Box<[u32]>,
    targets: Box<[TaskId]>,
}

impl Default for Successors {
    /// The table of no task: one offset, 0.
    fn default() -> Self {
        Self::from_lists::<[TaskId; 0]>([])
    }
}

impl Successors {
    /// The successors of each task, in task order.
    fn from_lists<I: IntoIterator<Item = TaskId>>(lists: impl IntoIterator<Item = I>) -> Self {
        let mut offsets = vec![0u32];
        let mut targets = Vec::new();
        for list in lists {
            targets.extend(list);
            offsets.push(u32::try_from(targets.len()).unwrap_or(u32::MAX));
        }
        Self {
            offsets: offsets.into(),
            targets: targets.into(),
        }
    }

    /// The offsets array.
    #[must_use]
    pub fn offsets(&self) -> &[u32] {
        &self.offsets
    }

    /// The targets array.
    #[must_use]
    pub fn targets(&self) -> &[TaskId] {
        &self.targets
    }

    /// The number of tasks the table has a row for.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.offsets.len().saturating_sub(1)
    }

    /// The successors of `task`: empty for a task past the last.
    #[must_use]
    pub fn of(&self, task: TaskId) -> &[TaskId] {
        let row = task.index();
        let (Some(&start), Some(&end)) = (self.offsets.get(row), self.offsets.get(row + 1)) else {
            return &[];
        };
        self.targets
            .get(start as usize..end as usize)
            .unwrap_or(&[])
    }
}

/// An operation of a task graph, named by its task and its position in the task. The position is private:
/// an id comes from [`TaskGraph::operations`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OperationId {
    /// The task that has the operation.
    pub task: TaskId,
    index: usize,
}

impl OperationId {
    /// The operation's position in its task.
    #[must_use]
    pub const fn index(self) -> usize {
        self.index
    }
}

impl fmt::Display for OperationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "operation {} of {}", self.index, self.task)
    }
}

/// The tasks of one block and the order they must run in.
///
/// Task `t` may start once every task that lists it as a successor has finished: `required[t]` is how many
/// there are, and `successors` lists the tasks that wait for `t`. Tasks that no edge orders may run together,
/// on any number of threads. `priority[t]` says which ready task to take first.
///
/// A task graph is made only by [`build`](Self::build), which takes the tasks in an order in which each follows the tasks
/// it waits for, so its edges lead from a task to a later one and it has no cycle. It derives the successor table and the
/// `required` counts from those edges and holds a priority for each task, so every table has a row for every task and
/// the counts are the edges into each task. What a strategy chooses is the tasks, the edges and the priorities; the
/// verifier asks whether the edges put every data edge of the program in order.
///
/// ```compile_fail
/// use tutti_graph_spec::TaskGraph;
///
/// // The tables are private: a graph cannot be made with counts that disagree with its edges.
/// let mut graph = TaskGraph::default();
/// graph.required = Box::new([1]);
/// ```
///
/// A handle of one build cannot name a task of another, so an edge cannot lead to a task that is not there yet:
///
/// ```compile_fail
/// use tutti_graph_spec::{NodeKey, Priority, Task, TaskGraph};
///
/// let mut stale = None;
/// TaskGraph::build(|builder| {
///     // The handle carries the lifetime of this build only, so it cannot leave it.
///     stale = Some(builder.push(Task::new(NodeKey::new(1), []), Priority::new(0), []));
/// });
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskGraph {
    tasks: Box<[Task]>,
    successors: Successors,
    required: Box<[u32]>,
    priority: Box<[Priority]>,
}

/// A task pushed into a [`TaskGraphBuilder`]: the handle that a later task names to wait for it.
///
/// It carries the lifetime of its build, which no other build shares, so it can be used only with the builder that made it, and
/// only after the push that made it: an edge always leads to a later task.
#[derive(Clone, Copy, Debug)]
pub struct Placed<'b> {
    task: TaskId,
    brand: PhantomData<fn(&'b ()) -> &'b ()>,
}

impl Placed<'_> {
    /// The task's id in the graph that is built.
    #[must_use]
    pub const fn id(self) -> TaskId {
        self.task
    }
}

/// The tasks of a [`TaskGraph`] being built, in the order they are pushed.
#[derive(Debug)]
pub struct TaskGraphBuilder<'b> {
    tasks: Vec<Task>,
    priority: Vec<Priority>,
    /// For each task, the earlier tasks it waits for, each once.
    after: Vec<Vec<u32>>,
    brand: PhantomData<fn(&'b ()) -> &'b ()>,
}

impl<'b> TaskGraphBuilder<'b> {
    /// Appends `task`, which waits for the tasks `after`, with `priority`. A task named twice is one edge.
    pub fn push(
        &mut self,
        task: Task,
        priority: Priority,
        after: impl IntoIterator<Item = Placed<'b>>,
    ) -> Placed<'b> {
        let id = TaskId::new(id_number(self.tasks.len()));
        let mut waits: Vec<u32> = after.into_iter().map(|placed| placed.task.get()).collect();
        waits.sort_unstable();
        waits.dedup();
        self.tasks.push(task);
        self.priority.push(priority);
        self.after.push(waits);
        Placed {
            task: id,
            brand: PhantomData,
        }
    }
}

impl TaskGraph {
    /// The task graph that `build` makes by pushing tasks into the builder it is given.
    #[must_use]
    pub fn build(build: impl for<'b> FnOnce(&mut TaskGraphBuilder<'b>)) -> Self {
        let mut builder = TaskGraphBuilder {
            tasks: Vec::new(),
            priority: Vec::new(),
            after: Vec::new(),
            brand: PhantomData,
        };
        build(&mut builder);
        let TaskGraphBuilder {
            tasks,
            priority,
            after,
            ..
        } = builder;
        let mut lists: Vec<Vec<TaskId>> = vec![Vec::new(); tasks.len()];
        for (task, waits) in after.iter().enumerate() {
            for &before in waits {
                // A task waits only for tasks pushed before it, so the list is there.
                lists[before as usize].push(TaskId::new(id_number(task)));
            }
        }
        Self {
            required: after.iter().map(|waits| id_number(waits.len())).collect(),
            successors: Successors::from_lists(lists),
            tasks: tasks.into(),
            priority: priority.into(),
        }
    }

    /// The tasks that wait for each task.
    #[must_use]
    pub fn successors(&self) -> &Successors {
        &self.successors
    }

    /// The number of predecessors of each task: how many times it is a target of the successors.
    #[must_use]
    pub fn required(&self) -> &[u32] {
        &self.required
    }

    /// The priority of each task.
    #[must_use]
    pub fn priority(&self) -> &[Priority] {
        &self.priority
    }

    /// The priority of each task, to change: the count stays the number of tasks.
    pub fn priority_mut(&mut self) -> &mut [Priority] {
        &mut self.priority
    }

    /// The tasks by [`TaskId`]. They partition the operations of the program.
    #[must_use]
    pub fn task_list(&self) -> &[Task] {
        &self.tasks
    }

    /// The tasks, to change what they hold: the count stays the number of tasks.
    pub fn task_list_mut(&mut self) -> &mut [Task] {
        &mut self.tasks
    }

    /// The number of tasks.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tasks.len()
    }

    /// Whether there is no task.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    /// The task `task`.
    #[must_use]
    pub fn task(&self, task: TaskId) -> Option<&Task> {
        self.tasks.get(task.index())
    }

    /// The operation `operation`.
    #[must_use]
    pub fn operation(&self, operation: OperationId) -> Option<&Operation> {
        self.task(operation.task)?.operations.get(operation.index)
    }

    /// Every task with its id, in task order.
    pub fn tasks(&self) -> impl ExactSizeIterator<Item = (TaskId, &Task)> {
        self.tasks
            .iter()
            .enumerate()
            .map(|(index, task)| (TaskId::new(id_number(index)), task))
    }

    /// Every operation with its id, in task order and then position in the task.
    pub fn operations(&self) -> impl Iterator<Item = (OperationId, &Operation)> {
        self.tasks().flat_map(|(task, items)| {
            items
                .operations
                .iter()
                .enumerate()
                .map(move |(index, operation)| (OperationId { task, index }, operation))
        })
    }

    /// The tasks with no predecessor, in task order: where a block starts.
    pub fn roots(&self) -> impl Iterator<Item = TaskId> + '_ {
        self.required
            .iter()
            .enumerate()
            .filter(|&(_, &required)| required == 0)
            .map(|(index, _)| TaskId::new(id_number(index)))
    }
}

/// The number of an id at `position` in its list.
fn id_number(position: usize) -> u32 {
    u32::try_from(position).unwrap_or(u32::MAX)
}
