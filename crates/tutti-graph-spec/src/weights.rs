//! The weights that order the tasks of a stage.

use crate::program::{Operation, Task};
use crate::wire::NodeKey;
use core::time::Duration;
use std::collections::BTreeMap;

/// The measured process time of each node: the weights that order the tasks of a stage.
///
/// It is plain data the caller builds with `from_iter` and passes to the compiler's `stage`; nothing reads a gauge, a clock or
/// a declaration for it. A weight is a `Duration`. A node with no entry was never measured and
/// weighs [`UNMEASURED`](Self::UNMEASURED), `Duration::MAX`: more than every measured time, so a
/// list sorted longest first starts with it. An op that is not a `Process` op weighs zero, and a
/// task weighs the saturating sum of its ops, so a task with an unmeasured op is unmeasured too.
///
/// ```
/// use core::time::Duration;
/// use tutti_graph_spec::{NodeKey, Weights};
///
/// let weights = Weights::from_iter([(NodeKey::new(1), Duration::from_micros(25))]);
/// assert_eq!(weights.get(NodeKey::new(1)), Duration::from_micros(25));
/// assert_eq!(weights.get(NodeKey::new(2)), Weights::UNMEASURED);
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Weights {
    measured: BTreeMap<NodeKey, Duration>,
}

impl Weights {
    /// The weight of a node that was never measured: more than every measured time.
    pub const UNMEASURED: Duration = Duration::MAX;

    /// The weight of the node `node`: its measured time, or [`UNMEASURED`](Self::UNMEASURED) if
    /// it has none.
    #[must_use]
    pub fn get(&self, node: NodeKey) -> Duration {
        self.measured
            .get(&node)
            .copied()
            .unwrap_or(Self::UNMEASURED)
    }

    /// The weight of `task`: the saturating sum of the weights of its ops. A `Process` op weighs
    /// its node, which is [`UNMEASURED`](Self::UNMEASURED) if the node has no entry; every other
    /// op weighs zero.
    #[must_use]
    pub fn of_task(&self, task: &Task) -> Duration {
        task.operations
            .iter()
            .map(|op| match op {
                Operation::Process(process) => self.get(process.node),
                _ => Duration::ZERO,
            })
            .fold(Duration::ZERO, Duration::saturating_add)
    }
}

impl FromIterator<(NodeKey, Duration)> for Weights {
    fn from_iter<I: IntoIterator<Item = (NodeKey, Duration)>>(times: I) -> Self {
        Self {
            measured: times.into_iter().collect(),
        }
    }
}
