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

/// The tasks reachable from each task by one edge or more, one bit for each pair.
///
/// A compile builds it once, over the [`Dependencies`](crate::Dependencies) of the program, and gives the
/// same one to its [`Order`](crate::Order) and its [`Place`](crate::Place): the transitive reduction an order
/// keeps leaves what a task reaches unchanged. Tasks are numbered as the dependencies number them, and an
/// order keeps that numbering.
#[derive(Clone, Debug)]
pub struct Reach {
    words_per_row: usize,
    bits: Vec<u64>,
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
        let words_per_row = count.div_ceil(64);
        let mut reach = Self {
            words_per_row,
            bits: vec![0; count * words_per_row],
        };
        for task in (0..count).rev() {
            let row = task * words_per_row;
            for &to in &successors[task] {
                assert!(to > task, "the task edges lead forward");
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

    /// The same reachability with task `task` renamed `number[task]`, `number` being a permutation.
    #[must_use]
    pub fn renumbered(&self, number: &[usize]) -> Self {
        let mut renamed = Self {
            words_per_row: self.words_per_row,
            bits: vec![0; self.bits.len()],
        };
        for (from, &renamed_from) in number.iter().enumerate() {
            let row = renamed_from * self.words_per_row;
            for (at, &word) in self.row(from).iter().enumerate() {
                let mut bits = word;
                while bits != 0 {
                    let to = at * 64 + bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    let target = number[to];
                    renamed.bits[row + target / 64] |= 1 << (target % 64);
                }
            }
        }
        renamed
    }

    /// Whether task `to` is reachable from task `from`.
    #[must_use]
    pub fn leads_to(&self, from: usize, to: usize) -> bool {
        self.bits[from * self.words_per_row + to / 64] >> (to % 64) & 1 == 1
    }

    /// The number of tasks.
    #[must_use]
    pub fn rows(&self) -> usize {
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

#[cfg(test)]
mod tests {
    use super::Reach;

    #[test]
    fn a_chain_reaches_every_later_task_and_renumbering_renames_the_pairs() {
        // 0 -> 1 -> 2, and 0 -> 3: task 0 reaches 1, 2 and 3, task 1 reaches 2.
        let reach = Reach::new(&[vec![1, 3], vec![2], vec![], vec![]]);
        let pairs = [(0, 1), (0, 2), (0, 3), (1, 2)];
        for from in 0..4 {
            for to in 0..4 {
                assert_eq!(reach.leads_to(from, to), pairs.contains(&(from, to)));
            }
        }
        // Task 0 becomes 2, 1 becomes 0, 2 becomes 3 and 3 becomes 1: the pairs (2,0) (2,3) (2,1) (0,3).
        let renamed = reach.renumbered(&[2, 0, 3, 1]);
        let pairs = [(2, 0), (2, 3), (2, 1), (0, 3)];
        for from in 0..4 {
            for to in 0..4 {
                assert_eq!(renamed.leads_to(from, to), pairs.contains(&(from, to)));
            }
        }
    }
}
