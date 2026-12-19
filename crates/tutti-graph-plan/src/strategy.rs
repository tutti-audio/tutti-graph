//! The strategies of the compiler: one trait for each subproblem, and the value that picks an implementation of
//! each.
//!
//! `compile` solves three subproblems in turn. A [`Cluster`] cuts the groups of a lowered program into tasks, an
//! [`Order`] decides which tasks wait for which and how urgent each is, and a [`Place`] puts every value in an
//! arena. None of them can make an unsafe draft that the verifier accepts: the verifier checks every strategy's
//! output.

use crate::lower::{GroupId, Lowering};
use crate::reach::Reach;
use crate::tasks::{Dependencies, GroupEdges};
use crate::weights::Weights;
use core::fmt::Debug;
use std::borrow::Cow;
use tutti_graph_spec::{Storage, TaskGraph};

/// Cuts the groups of a program into tasks.
pub trait Cluster: Debug + Send + Sync {
    /// The chains of groups that become one task each. Every group is in exactly one chain, and a chain lists its
    /// groups in the order their operations run.
    fn chains(&self, edges: &GroupEdges) -> Vec<Vec<GroupId>>;
}

/// Decides the order between tasks and their priorities.
pub trait Order: Debug + Send + Sync {
    /// The task graph of `dependencies`: the same tasks (in any order), with edges that put every dependency in
    /// order, the count of predecessors of each task, and a priority for each.
    ///
    /// `reach` is the reachability of `dependencies`, built once by the compiler. The [`Ordered`] returned carries the
    /// reachability of the graph made, numbered as that graph numbers its tasks: `reach` itself when the edges made
    /// lead from a task only to what it already reached, and a larger one when the order adds edges of its own.
    fn order<'r>(
        &self,
        dependencies: Dependencies,
        reach: &'r Reach,
        weights: &Weights,
    ) -> Ordered<'r>;
}

/// What an [`Order`] strategy makes: the task graph and its reachability.
#[derive(Clone, Debug)]
pub struct Ordered<'r> {
    /// The task graph.
    pub graph: TaskGraph,
    /// What each task of `graph` leads to, through the edges of `graph`.
    pub reach: Cow<'r, Reach>,
}

/// What a [`Place`] strategy is given.
#[derive(Clone, Copy, Debug)]
pub struct PlaceInput<'a> {
    /// The lowering of the program: the size of each value and what the outputs read.
    pub lowering: &'a Lowering,
    /// The task graph the values are placed against.
    pub tasks: &'a TaskGraph,
    /// What each task of `tasks` leads to: the reachability the [`Order`] strategy returned with `tasks`.
    pub reach: &'a Reach,
}

/// Puts every value in an arena.
pub trait Place: Debug + Send + Sync {
    /// The storage of the program: an offset in its arena for each value.
    fn place(&self, input: &PlaceInput<'_>) -> Storage;
}

/// The three strategies a compilation uses.
///
/// The default is the dataflow strategy: maximal chains, edges that are the transitive reduction of the data edges with the
/// b-level as priority, and best-fit placement along the order of the task graph. [`staged`](Self::staged) is
/// the stage design: stage layering and size classes, which the board measures the dataflow strategy against.
#[derive(Debug)]
pub struct Strategy {
    /// The clustering.
    pub cluster: Box<dyn Cluster>,
    /// The order and the priorities.
    pub order: Box<dyn Order>,
    /// The placement.
    pub place: Box<dyn Place>,
}

impl Strategy {
    /// A strategy of the given parts. A `Place` may assume what the `Order` gives; the pairing is the caller's, and
    /// the verifier refuses a pair that makes an unsafe draft.
    #[must_use]
    pub fn new(
        cluster: impl Cluster + 'static,
        order: impl Order + 'static,
        place: impl Place + 'static,
    ) -> Self {
        Self {
            cluster: Box::new(cluster),
            order: Box::new(order),
            place: Box::new(place),
        }
    }

    /// The dataflow strategy: maximal chains, the reduction of the data edges ranked by b-level, best-fit offsets.
    #[must_use]
    pub fn dataflow() -> Self {
        Self::new(crate::MaximalChains, crate::CriticalPath, crate::BestFit)
    }

    /// The staged strategy: maximal chains, stage layering (every task of a stage before every task of the next) and left-edge
    /// colouring by exact size class, mapped into arena offsets.
    #[must_use]
    pub fn staged() -> Self {
        Self::new(crate::MaximalChains, crate::StageLayers, crate::SizeClasses)
    }
}

impl Default for Strategy {
    fn default() -> Self {
        Self::dataflow()
    }
}
