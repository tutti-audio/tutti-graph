//! The weights that set the priorities of the tasks.

use core::time::Duration;
use std::collections::BTreeMap;
use tutti_graph_spec::{NodeKey, Operation, Task};

/// The measured process time of each node: the weights that set the priorities of the tasks.
///
/// It is plain data the caller builds with `from_iter` and passes to [`compile`](crate::compile); nothing
/// reads a gauge, a clock or a declaration for it. A node with no entry was never measured and weighs
/// [`UNMEASURED`](Self::UNMEASURED), `Duration::MAX`: more than every measured time, so a list sorted
/// longest first starts with it. An operation that is not a `Process` weighs zero, and a task weighs the
/// saturating sum of its operations, so a task with an unmeasured operation is unmeasured too. The
/// source vertex of a task is the tie-break when the compiler orders tasks of equal weight.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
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

    /// The weight of `task`: the saturating sum of the weights of its operations.
    #[must_use]
    pub fn of_task(&self, task: &Task) -> Duration {
        task.operations
            .iter()
            .map(|operation| match operation {
                Operation::Process(process) => self.get(process.node),
                _ => Duration::ZERO,
            })
            .fold(Duration::ZERO, Duration::saturating_add)
    }
}

impl Weights {
    /// The weight of `task` in nanoseconds, with no saturation: the sum of the weights of its operations as a
    /// number wide enough that the sum over a whole graph of unmeasured nodes does not wrap. The priorities and
    /// the critical path are computed from it.
    #[must_use]
    pub fn nanos_of_task(&self, task: &Task) -> u128 {
        task.operations
            .iter()
            .map(|operation| match operation {
                Operation::Process(process) => self.get(process.node).as_nanos(),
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
