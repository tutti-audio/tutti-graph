//! Which tasks lead to which: topological order and reachability in bitsets.

use tutti_graph_spec::{TaskGraph, TaskId};

/// The successors of task `task` of `tasks`, as indices.
///
/// [`TaskGraph::build`] makes every edge lead to a later task, so the task order is a topological
/// order and a walk over a task graph needs no other.
pub(crate) fn successors(tasks: &TaskGraph, task: usize) -> impl Iterator<Item = usize> + '_ {
    let id = TaskId::new(
        u32::try_from(task)
            .expect("draft checked that the tasks, no more than the groups, fit a u32"),
    );
    tasks.successors(id).iter().map(|next| next.index())
}

/// An order of the tasks in which every task follows the tasks that lead to it directly: Kahn's algorithm, ties by
/// index.
///
/// # Panics
///
/// If the lists have a cycle: the compiler's own edges never do.
pub(crate) fn topological_order(successors: &[Vec<usize>]) -> Vec<usize> {
    let mut waiting = vec![0usize; successors.len()];
    for list in successors {
        for &to in list {
            waiting[to] += 1;
        }
    }
    let mut order: Vec<usize> = (0..successors.len())
        .filter(|&task| waiting[task] == 0)
        .collect();
    let mut next = 0;
    while next < order.len() {
        let task = order[next];
        next += 1;
        for &to in &successors[task] {
            waiting[to] -= 1;
            if waiting[to] == 0 {
                order.push(to);
            }
        }
    }
    assert_eq!(order.len(), successors.len(), "the task edges have a cycle");
    order
}

/// The tasks reachable from each task by one edge or more.
pub(crate) struct Reach {
    words_per_row: usize,
    bits: Vec<u64>,
}

impl Reach {
    /// The reachability of `successors`, given a topological `order` of them.
    pub(crate) fn new(successors: &[Vec<usize>], order: &[usize]) -> Self {
        Self::walk(successors.len(), order.iter().rev().copied(), |task| {
            successors[task].iter().copied()
        })
    }

    /// The reachability of the edges of `tasks`, walked from the last task back.
    pub(crate) fn from_tasks(tasks: &TaskGraph) -> Self {
        Self::walk(tasks.len(), (0..tasks.len()).rev(), |task| {
            successors(tasks, task)
        })
    }

    /// The reachability of `count` tasks, taken so that each comes after every task it leads to.
    fn walk<I: Iterator<Item = usize>>(
        count: usize,
        last_first: impl Iterator<Item = usize>,
        successors: impl Fn(usize) -> I,
    ) -> Self {
        let words_per_row = count.div_ceil(64);
        let mut reach = Self {
            words_per_row,
            bits: vec![0; count * words_per_row],
        };
        for task in last_first {
            let row = task * words_per_row;
            for to in successors(task) {
                let other = to * words_per_row;
                for word in 0..words_per_row {
                    let bits = reach.bits[other + word];
                    reach.bits[row + word] |= bits;
                }
                reach.bits[row + to / 64] |= 1 << (to % 64);
            }
        }
        reach
    }

    /// Whether task `to` is reachable from task `from`.
    pub(crate) fn leads_to(&self, from: usize, to: usize) -> bool {
        self.bits[from * self.words_per_row + to / 64] >> (to % 64) & 1 == 1
    }

    /// The number of tasks.
    pub(crate) fn rows(&self) -> usize {
        self.bits.len().checked_div(self.words_per_row).unwrap_or(0)
    }

    /// The words of a row.
    pub(crate) fn words(&self) -> usize {
        self.words_per_row
    }

    /// The row of `task` as words.
    pub(crate) fn row(&self, task: usize) -> &[u64] {
        &self.bits[task * self.words_per_row..(task + 1) * self.words_per_row]
    }
}
