//! The weights that order the tasks of a stage.

use crate::key::NodeKey;
use crate::program::{Op, Program, Task};
use core::time::Duration;
use std::collections::BTreeMap;

/// The measured process time of each node: the weights that order the tasks of a stage.
///
/// It is plain data the caller passes to the compiler's `stage`; nothing reads a gauge, a clock or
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

    /// No node measured: every node weighs [`UNMEASURED`](Self::UNMEASURED).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records `time` as the weight of `key`, and returns the time it replaces.
    pub fn set(&mut self, key: NodeKey, time: Duration) -> Option<Duration> {
        self.measured.insert(key, time)
    }

    /// The weight of the node `key`: its measured time, or [`UNMEASURED`](Self::UNMEASURED) if
    /// it has none.
    #[must_use]
    pub fn get(&self, key: NodeKey) -> Duration {
        self.measured.get(&key).copied().unwrap_or(Self::UNMEASURED)
    }

    /// The number of nodes measured.
    #[must_use]
    pub fn len(&self) -> usize {
        self.measured.len()
    }

    /// Whether no node is measured.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.measured.is_empty()
    }

    /// The weight of `op` in `program`: a `Process` op weighs its node, which is
    /// [`UNMEASURED`](Self::UNMEASURED) if the node is not in the program's table; every other op
    /// weighs zero.
    #[must_use]
    pub fn of_op(&self, program: &Program, op: &Op) -> Duration {
        match op {
            Op::Process(process) => program
                .nodes
                .get(process.node.get() as usize)
                .map_or(Self::UNMEASURED, |&key| self.get(key)),
            _ => Duration::ZERO,
        }
    }

    /// The weight of `task` in `program`: the saturating sum of the weights of its ops.
    #[must_use]
    pub fn of_task(&self, program: &Program, task: &Task) -> Duration {
        task.ops
            .iter()
            .map(|op| self.of_op(program, op))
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

impl Extend<(NodeKey, Duration)> for Weights {
    fn extend<I: IntoIterator<Item = (NodeKey, Duration)>>(&mut self, times: I) {
        self.measured.extend(times);
    }
}
