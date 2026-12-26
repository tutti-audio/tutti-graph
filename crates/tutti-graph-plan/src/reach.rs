//! Which tasks lead to which: topological order and reachability in bitsets.

use tutti_graph_spec::BitMatrix;

/// An order of the tasks in which every task follows the tasks that lead to it directly: Kahn's
/// algorithm, ties by index.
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
/// A compile builds it once, over the [`Dependencies`](crate::tasks::Dependencies) of the program.
/// The task graph's edges are their transitive reduction, which reaches what the dependencies
/// reach, so placement reads the same one.
#[derive(Clone, Debug)]
pub(crate) struct Reach {
    leads_to: BitMatrix,
}

impl Reach {
    /// The reachability of `successors`, whose every edge leads to a higher index.
    ///
    /// # Panics
    ///
    /// If an edge leads to the same task or a lower one: the compiler's own edges never do.
    #[must_use]
    pub(crate) fn new(successors: &[Vec<usize>]) -> Self {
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
    pub(crate) fn leads_to(&self, from: usize, to: usize) -> bool {
        self.leads_to.contains(from, to)
    }

    /// The number of tasks.
    #[must_use]
    pub(crate) fn task_count(&self) -> usize {
        self.leads_to.rows()
    }

    /// The table of the pairs: row `from` has the column of each task reachable from `from`.
    pub(crate) const fn table(&self) -> &BitMatrix {
        &self.leads_to
    }
}
