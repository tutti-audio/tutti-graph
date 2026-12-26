//! The node timings that set the priority of each task.

use core::time::Duration;
use std::collections::BTreeMap;
use tutti_graph_spec::{NodeKey, Operation, Task};

/// How long each node took to compute, used to set the priority of each task.
///
/// When a thread finishes a task and several others become ready, it goes on with the one that has
/// the most work after it. A node with no
/// entry was never measured and counts as [`UNMEASURED`](Self::UNMEASURED), longer than any
/// measured time.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use tutti_graph_plan::Weights;
/// use tutti_graph_spec::NodeKey;
///
/// let mut weights = Weights::from_iter([(NodeKey::new(1), Duration::from_micros(20))]);
/// assert_eq!(weights.get(NodeKey::new(1)), Duration::from_micros(20));
/// assert_eq!(weights.get(NodeKey::new(2)), Weights::UNMEASURED);
///
/// weights.extend([(NodeKey::new(2), Duration::from_micros(5))]);
/// assert_eq!(weights.get(NodeKey::new(2)), Duration::from_micros(5));
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Weights {
    measured: BTreeMap<NodeKey, Duration>,
}

impl Weights {
    /// The time taken to stand for a node that was never measured: [`Duration::MAX`].
    pub const UNMEASURED: Duration = Duration::MAX;

    /// Returns the time of `node`, or [`UNMEASURED`](Self::UNMEASURED) if it has none.
    ///
    /// See [`Weights`] for an example.
    #[must_use]
    pub fn get(&self, node: NodeKey) -> Duration {
        self.measured
            .get(&node)
            .copied()
            .unwrap_or(Self::UNMEASURED)
    }
}

impl Weights {
    /// The weight of `task` in nanoseconds, with no saturation: the sum of the weights of its
    /// operations as a number wide enough that the sum over a whole graph of unmeasured nodes does
    /// not wrap. The priorities and the critical path are computed from it.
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
