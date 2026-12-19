//! Which tasks lead to which: topological order and reachability in bitsets.

use tutti_graph_spec::{BitMatrix, TaskGraph, TaskId};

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

/// The tasks reachable from each task by one edge or more, one bit for each pair.
///
/// A compile builds it once, over the [`Dependencies`](crate::Dependencies) of the program, and gives it to
/// the [`Order`](crate::Order). The order returns the reachability of the task graph it made: the same one when
/// its edges are the dependencies or their transitive reduction, which reach what the dependencies reach, and
/// another when it adds edges of its own. The [`Place`](crate::Place) strategy reads that one.
#[derive(Clone, Debug)]
pub struct Reach {
    leads_to: BitMatrix,
}

impl Reach {
    /// The reachability of `successors`, whose every edge leads to a higher index.
    ///
    /// # Panics
    ///
    /// If an edge leads to the same task or a lower one: the compiler's own edges never do.
    #[must_use]
    pub fn new(successors: &[Vec<usize>]) -> Self {
        let count = successors.len();
        let mut leads_to = BitMatrix::new(count, count);
        for task in (0..count).rev() {
            for &to in &successors[task] {
                assert!(to > task, "the task edges lead forward");
                leads_to.union_row(task, to);
                leads_to.insert(task, to);
            }
        }
        Self { leads_to }
    }

    /// Whether task `to` is reachable from task `from`.
    #[must_use]
    pub fn leads_to(&self, from: usize, to: usize) -> bool {
        self.leads_to.contains(from, to)
    }

    /// The number of tasks.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.leads_to.rows()
    }

    /// The table of the pairs: row `from` has the column of each task reachable from `from`.
    pub(crate) const fn table(&self) -> &BitMatrix {
        &self.leads_to
    }
}
