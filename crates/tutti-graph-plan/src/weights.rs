//! The weights that set the priorities of the tasks.

use core::time::Duration;
use std::collections::BTreeMap;
use tutti_graph_spec::{NodeKey, Operation, Task};

/// The measured process time of each node: the weights that set the priorities of the tasks.
///
/// It is plain data the caller builds with `from_iter` and passes to [`compile`](crate::compile); nothing
/// reads a gauge, a clock or a declaration for it. A node with no entry was never measured and weighs
/// [`UNMEASURED`](Self::UNMEASURED), `Duration::MAX`: more than every measured time, so a list sorted
/// longest first starts with it. An operation that is not a `NodeCall` weighs zero, and a task weighs the
/// sum of its operations in nanoseconds, so a task with an unmeasured operation weighs at least `UNMEASURED`. The
/// head of a task is the tie-break when the compiler orders tasks of equal weight.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Weights {
    measured: BTreeMap<NodeKey, Duration>,
}

impl Weights {
    /// The weight of a node that was never measured: more than every measured time.
    pub const UNMEASURED: Duration = Duration::MAX;

    /// The weight of the node `node`: its measured time, or [`UNMEASURED`](Self::UNMEASURED) if it
    /// has none.
    #[must_use]
    pub fn get(&self, node: NodeKey) -> Duration {
        self.measured
            .get(&node)
            .copied()
            .unwrap_or(Self::UNMEASURED)
    }
}

impl Weights {
    /// The weight of `task` in nanoseconds, with no saturation: the sum of the weights of its operations as a
    /// number wide enough that the sum over a whole graph of unmeasured nodes does not wrap. The priorities and
    /// the critical path are computed from it.
    #[must_use]
    pub(crate) fn task_weight_nanos(&self, task: &Task) -> u128 {
        task.operations
            .iter()
            .map(|operation| match operation {
                Operation::Call(call) => self.get(call.node).as_nanos(),
                _ => 0,
            })
            .sum()
    }
}

impl FromIterator<(NodeKey, Duration)> for Weights {
    fn from_iter<I: IntoIterator<Item = (NodeKey, Duration)>>(times: I) -> Self {
        Self {
            measured: times.into_iter().collect(),
        }
    }
}

impl Extend<(NodeKey, Duration)> for Weights {
    fn extend<I: IntoIterator<Item = (NodeKey, Duration)>>(&mut self, times: I) {
        self.measured.extend(times);
    }
}

#[cfg(test)]
mod tests;
