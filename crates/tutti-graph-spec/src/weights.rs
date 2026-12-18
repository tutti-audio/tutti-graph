//! The weights that order the tasks of a stage.

use crate::key::NodeKey;
use crate::program::{Op, Program, Task};
use core::iter::Sum;
use core::ops::Add;
use core::time::Duration;
use std::collections::BTreeMap;

/// The weight of a node, an op or a task: a measured process time, or heavy.
///
/// A weight that was never measured is heavy. Heavy is greater than every measured weight, so a
/// list sorted by weight descending, longest first, starts with it, and a sum that has a heavy part
/// is heavy. Measured weights add and saturate.
///
/// ```
/// use core::time::Duration;
/// use tutti_graph_spec::Weight;
///
/// let fast = Weight::Measured(Duration::from_micros(40));
/// let slow = Weight::Measured(Duration::from_micros(900));
/// assert!(Weight::Heavy > slow && slow > fast);
/// assert_eq!(fast + slow, Weight::Measured(Duration::from_micros(940)));
/// assert_eq!(fast + Weight::Heavy, Weight::Heavy);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Weight {
    /// The process time measured for the node, smoothed by whoever measured it.
    Measured(Duration),
    /// Never measured: heavier than every measured weight.
    Heavy,
}

impl Weight {
    /// The weight of an op that costs nothing, such as a join or an align.
    pub const NONE: Self = Self::Measured(Duration::ZERO);
}

impl PartialOrd for Weight {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Weight {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        match (self, other) {
            (Self::Measured(a), Self::Measured(b)) => a.cmp(b),
            (Self::Measured(_), Self::Heavy) => core::cmp::Ordering::Less,
            (Self::Heavy, Self::Measured(_)) => core::cmp::Ordering::Greater,
            (Self::Heavy, Self::Heavy) => core::cmp::Ordering::Equal,
        }
    }
}

impl Add for Weight {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        match (self, other) {
            (Self::Measured(a), Self::Measured(b)) => Self::Measured(a.saturating_add(b)),
            _ => Self::Heavy,
        }
    }
}

impl Sum for Weight {
    fn sum<I: Iterator<Item = Self>>(weights: I) -> Self {
        weights.fold(Self::NONE, Add::add)
    }
}

/// The measured process time of each node: the weights that order the tasks of a stage.
///
/// It is plain data the caller passes to the compiler's `stage`; nothing reads a gauge, a clock or
/// a declaration for it. A node with no entry was never measured and is [`Weight::Heavy`]. An op
/// that is not a `Process` op weighs [`Weight::NONE`], and a task weighs the sum of its ops.
///
/// ```
/// use core::time::Duration;
/// use tutti_graph_spec::{NodeKey, Weight, Weights};
///
/// let weights = Weights::from_iter([(NodeKey::new(1), Duration::from_micros(25))]);
/// assert_eq!(weights.get(NodeKey::new(1)), Weight::Measured(Duration::from_micros(25)));
/// assert_eq!(weights.get(NodeKey::new(2)), Weight::Heavy);
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Weights {
    measured: BTreeMap<NodeKey, Duration>,
}

impl Weights {
    /// No node measured: every node is heavy.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records `time` as the weight of `key`, and returns the time it replaces.
    pub fn set(&mut self, key: NodeKey, time: Duration) -> Option<Duration> {
        self.measured.insert(key, time)
    }

    /// The weight of the node `key`: its measured time, or heavy if it has none.
    #[must_use]
    pub fn get(&self, key: NodeKey) -> Weight {
        self.measured
            .get(&key)
            .map_or(Weight::Heavy, |&time| Weight::Measured(time))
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

    /// The weight of `op` in `program`: a `Process` op weighs its node, which is heavy if the
    /// node is not in the program's table; every other op weighs [`Weight::NONE`].
    #[must_use]
    pub fn of_op(&self, program: &Program, op: &Op) -> Weight {
        match op {
            Op::Process(process) => program
                .nodes
                .get(process.node.get() as usize)
                .map_or(Weight::Heavy, |&key| self.get(key)),
            _ => Weight::NONE,
        }
    }

    /// The weight of `task` in `program`: the sum of the weights of its ops.
    #[must_use]
    pub fn of_task(&self, program: &Program, task: &Task) -> Weight {
        task.ops.iter().map(|op| self.of_op(program, op)).sum()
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
