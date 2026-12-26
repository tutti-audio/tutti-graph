//! The task graph of a draft: the tasks, the order they must run in and how urgent each is.

use crate::program::Operation;
use crate::wire::NodeKey;
use core::fmt;
use core::marker::PhantomData;

/// A chain of operations that one thread runs without a break.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Task {
    /// The node or output at the start of the chain.
    ///
    /// It names the task in errors, and breaks ties when a compiler orders tasks of equal weight.
    pub head: NodeKey,
    /// The operations, in the order they run.
    pub operations: Box<[Operation]>,
}

impl Task {
    /// Creates a task from its head and operations. See [`Plan::verify`](crate::Plan::verify) for
    /// an example.
    #[must_use]
    pub fn new(head: NodeKey, operations: impl IntoIterator<Item = Operation>) -> Self {
        Self {
            head,
            operations: operations.into_iter().collect(),
        }
    }
}

/// The number of a task in its [`TaskGraph`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskId(u32);

impl TaskId {
    /// Creates the id of task number `index`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_spec::TaskId;
    ///
    /// assert_eq!(TaskId::new(2).to_string(), "task 2");
    /// assert_eq!((TaskId::new(2).get(), TaskId::new(2).index()), (2, 2_usize));
    /// assert_eq!(TaskId::from_position(2), TaskId::new(2));
    /// ```
    #[must_use]
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    /// Creates the id of the task at `position` in the graph's list.
    ///
    /// A position past `u32::MAX` gives the last id. See [`TaskId::new`] for an example.
    #[must_use]
    pub fn from_position(position: usize) -> Self {
        Self::new(id_number(position))
    }

    /// Returns the task's number.
    ///
    /// See [`TaskId::new`] for an example.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Returns the number as a list index.
    ///
    /// See [`TaskId::new`] for an example.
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

/// How urgent a task is: a higher rank runs first when several are ready.
///
/// It is only a hint. It never changes what a block computes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Priority(u32);

impl Priority {
    /// Creates a priority of rank `rank`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_spec::Priority;
    ///
    /// assert!(Priority::new(2) > Priority::new(1));
    /// assert_eq!(Priority::default().get(), 0);
    /// ```
    #[must_use]
    pub const fn new(rank: u32) -> Self {
        Self(rank)
    }

    /// Returns the rank.
    ///
    /// See [`Priority::new`] for an example.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

/// The successors of every task in compressed form: one array of offsets and one of targets.
///
/// The successors of task `t` are `targets[offsets[t]..offsets[t + 1]]`, so `offsets` has one entry
/// more than there are tasks. A table is made only by a [`TaskGraph`], which derives it from the
/// edges, so it is consistent.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Successors {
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

    /// The successors of `task`: empty for a task past the last.
    fn get(&self, task: TaskId) -> &[TaskId] {
        let row = task.index();
        let (Some(&start), Some(&end)) = (self.offsets.get(row), self.offsets.get(row + 1)) else {
            return &[];
        };
        self.targets
            .get(start as usize..end as usize)
            .unwrap_or(&[])
    }
}

/// An operation of a task graph, named by its task and its place in the task.
///
/// Get one from [`TaskGraph::operations`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OperationId {
    /// The task that has the operation.
    pub task: TaskId,
    index: u32,
}

impl OperationId {
    /// Returns the operation's place in its task.
    ///
    /// See [`TaskGraph::operation`] for an example.
    #[must_use]
    pub const fn index(self) -> u32 {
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
/// A task may start when every task it waits for has finished. Tasks that nothing orders may run at
/// the same time, on any number of threads. A *priority* says which ready task to take first.
///
/// Make one with [`build`](Self::build). You push tasks in an order in which each comes after the
/// ones it waits for, so there can be no loop and the tables always agree.
///
/// # Examples
///
/// Two sources, and a mix that waits for both:
///
/// ```
/// use tutti_graph_spec::{NodeKey, Priority, Task, TaskGraph, TaskId};
///
/// let task = |key| Task::new(NodeKey::new(key), []);
/// let graph = TaskGraph::build(|tasks| {
///     let left = tasks.push(task(1), Priority::new(1), []);
///     let right = tasks.push(task(2), Priority::new(1), []);
///     tasks.push(task(3), Priority::new(0), [left, right]);
/// });
///
/// assert_eq!(graph.len(), 3);
/// assert_eq!(graph.roots().collect::<Vec<_>>(), [TaskId::new(0), TaskId::new(1)]);
/// assert_eq!(graph.successors(TaskId::new(0)), [TaskId::new(2)]);
/// assert_eq!(graph.in_degrees(), [0, 0, 2]);
/// assert_eq!(graph.task(TaskId::new(2)).map(|t| t.head), Some(NodeKey::new(3)));
/// ```
///
/// The tables are private, so counts cannot disagree with the edges:
///
/// ```compile_fail
/// use tutti_graph_spec::TaskGraph;
///
/// let mut graph = TaskGraph::default();
/// graph.in_degrees = Box::new([1]);
/// ```
///
/// A handle belongs to one `build`, so an edge cannot lead to a task that is not there:
///
/// ```compile_fail
/// use tutti_graph_spec::{NodeKey, Priority, Task, TaskGraph};
///
/// let mut stale = None;
/// TaskGraph::build(|builder| {
///     stale = Some(builder.push(Task::new(NodeKey::new(1), []), Priority::new(0), []));
/// });
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct TaskGraph {
    tasks: Box<[Task]>,
    successors: Successors,
    in_degrees: Box<[u32]>,
    priority: Box<[Priority]>,
}

/// A task already pushed into a [`TaskGraphBuilder`], which a later task names to wait for it.
///
/// It only works with the builder that made it. So an edge always leads to a later task.
#[derive(Clone, Copy, Debug)]
pub struct TaskHandle<'b> {
    task: TaskId,
    brand: PhantomData<fn(&'b ()) -> &'b ()>,
}

impl TaskHandle<'_> {
    /// Returns the task's id in the finished graph.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_spec::{NodeKey, Priority, Task, TaskGraph, TaskId};
    ///
    /// TaskGraph::build(|tasks| {
    ///     let first = tasks.push(Task::new(NodeKey::new(1), []), Priority::default(), []);
    ///     assert_eq!(first.id(), TaskId::new(0));
    /// });
    /// ```
    #[must_use]
    pub const fn id(self) -> TaskId {
        self.task
    }
}

/// Collects the tasks of a [`TaskGraph`], in the order they are pushed.
#[derive(Debug)]
pub struct TaskGraphBuilder<'b> {
    tasks: Vec<Task>,
    priority: Vec<Priority>,
    /// For each task, the earlier tasks it waits for, each once.
    after: Vec<Vec<u32>>,
    brand: PhantomData<fn(&'b ()) -> &'b ()>,
}

impl<'b> TaskGraphBuilder<'b> {
    /// Adds a task that waits for the tasks `after`, and returns its handle.
    ///
    /// A task named twice in `after` counts once. See [`TaskGraph`] for an example.
    pub fn push(
        &mut self,
        task: Task,
        priority: Priority,
        after: impl IntoIterator<Item = TaskHandle<'b>>,
    ) -> TaskHandle<'b> {
        let id = TaskId::from_position(self.tasks.len());
        let mut waits: Vec<u32> = after.into_iter().map(|placed| placed.task.get()).collect();
        waits.sort_unstable();
        waits.dedup();
        self.tasks.push(task);
        self.priority.push(priority);
        self.after.push(waits);
        TaskHandle {
            task: id,
            brand: PhantomData,
        }
    }
}

impl TaskGraph {
    /// Creates a task graph from the tasks that `build` pushes. See [`TaskGraph`] for an example.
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
                lists[before as usize].push(TaskId::from_position(task));
            }
        }
        Self {
            in_degrees: after.iter().map(|waits| id_number(waits.len())).collect(),
            successors: Successors::from_lists(lists),
            tasks: tasks.into(),
            priority: priority.into(),
        }
    }

    /// Returns the tasks that wait for `task`, in task order. Empty past the last task.
    ///
    /// See [`TaskGraph`] for an example.
    #[must_use]
    pub fn successors(&self, task: TaskId) -> &[TaskId] {
        self.successors.get(task)
    }

    /// Returns, for each task, how many tasks it waits for.
    #[must_use]
    pub fn in_degrees(&self) -> &[u32] {
        &self.in_degrees
    }

    /// Returns the priority of each task.
    #[must_use]
    pub fn priorities(&self) -> &[Priority] {
        &self.priority
    }

    /// Returns the tasks in [`TaskId`] order. Together they have every operation of the program.
    #[must_use]
    pub fn task_list(&self) -> &[Task] {
        &self.tasks
    }

    /// Returns the number of tasks.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tasks.len()
    }

    /// Returns whether there is no task.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    /// Returns a task, or `None` past the last. See [`TaskGraph`] for an example.
    #[must_use]
    pub fn task(&self, task: TaskId) -> Option<&Task> {
        self.tasks.get(task.index())
    }

    /// Returns an operation, or `None` if the id names none.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_spec::{
    ///     Input, NodeKey, Operation, Priority, Task, TaskGraph, ValueCopy, ValueId,
    /// };
    ///
    /// let copy = Operation::CopyEvents(ValueCopy { input: Input::Silence(()), output: ValueId::new(0) });
    /// let graph = TaskGraph::build(|tasks| {
    ///     tasks.push(Task::new(NodeKey::new(1), [copy.clone()]), Priority::default(), []);
    /// });
    /// let (id, _) = graph.operations().next().unwrap();
    /// assert_eq!(graph.operation(id), Some(&copy));
    /// assert_eq!((id.task.get(), id.index()), (0, 0));
    /// assert_eq!(id.to_string(), "operation 0 of task 0");
    /// ```
    #[must_use]
    pub fn operation(&self, operation: OperationId) -> Option<&Operation> {
        self.task(operation.task)?
            .operations
            .get(operation.index as usize)
    }

    /// Returns every task with its id, in task order.
    pub fn tasks(&self) -> impl ExactSizeIterator<Item = (TaskId, &Task)> {
        self.tasks
            .iter()
            .enumerate()
            .map(|(index, task)| (TaskId::from_position(index), task))
    }

    /// Returns every operation with its id, in task order and then by place in the task.
    ///
    /// See [`operation`](Self::operation) for an example.
    pub fn operations(&self) -> impl Iterator<Item = (OperationId, &Operation)> {
        self.tasks().flat_map(|(task, items)| {
            items
                .operations
                .iter()
                .enumerate()
                .map(move |(index, operation)| {
                    (
                        OperationId {
                            task,
                            index: id_number(index),
                        },
                        operation,
                    )
                })
        })
    }

    /// Returns the tasks that wait for nothing: where a block starts.
    pub fn roots(&self) -> impl Iterator<Item = TaskId> + '_ {
        self.in_degrees
            .iter()
            .enumerate()
            .filter(|&(_, &in_degree)| in_degree == 0)
            .map(|(index, _)| TaskId::from_position(index))
    }
}

/// The number of an id at `position` in its list.
fn id_number(position: usize) -> u32 {
    u32::try_from(position).unwrap_or(u32::MAX)
}
