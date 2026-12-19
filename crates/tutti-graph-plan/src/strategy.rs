//! The strategies of the compiler: one trait for each subproblem, and the value that picks an implementation of
//! each.
//!
//! `compile` solves three subproblems in turn. A [`Cluster`] cuts the groups of a lowered program into tasks, an
//! [`Order`] decides which tasks wait for which and how urgent each is, and a [`Place`] puts every value in an
//! arena. None of them can make an unsafe draft that the verifier accepts: the verifier checks every strategy's
//! output.

use crate::lower::Lowered;
use crate::reach::Reach;
use crate::tasks::{Dependencies, GroupEdges};
use crate::weights::Weights;
use core::fmt::Debug;
use tutti_graph_spec::{Storage, TaskGraph};

/// Cuts the groups of a program into tasks.
pub trait Cluster: Debug + Send + Sync {
    /// The chains of groups that become one task each. Every group is in exactly one chain, and a chain lists its
    /// groups in the order their operations run.
    fn chains(&self, edges: &GroupEdges) -> Vec<Vec<usize>>;
}

/// Decides the order between tasks and their priorities.
pub trait Order: Debug + Send + Sync {
    /// The task graph of `dependencies`: the same tasks (in any order), with edges that put
    /// every dependency in order, the count of predecessors of each task, and a priority for each. `reach` is the
    /// reachability of `dependencies`, which the compiler builds once and gives, renumbered as the order says,
    /// to the [`Place`] strategy.
    fn order(&self, dependencies: Dependencies, reach: &Reach, weights: &Weights) -> Ordered;
}

/// What an [`Order`] strategy makes: the task graph, and how its tasks are numbered against the dependencies.
#[derive(Clone, Debug)]
pub struct Ordered {
    /// The task graph.
    pub graph: TaskGraph,
    /// The number in `graph` of each task of the dependencies, or `None` when `graph` numbers its tasks as the
    /// dependencies do. The compiler uses it to hand the [`Place`] strategy the one reachability, in the numbering
    /// of `graph`.
    pub renumbering: Option<Vec<usize>>,
}

impl Ordered {
    /// A `graph` numbered as the dependencies are.
    #[must_use]
    pub const fn kept(graph: TaskGraph) -> Self {
        Self {
            graph,
            renumbering: None,
        }
    }
}

/// What a [`Place`] strategy is given.
#[derive(Clone, Copy, Debug)]
pub struct PlaceInput<'a> {
    /// The program lowered: the size of each value and what the outputs read.
    pub lowered: &'a Lowered,
    /// The task graph the values are placed against.
    pub tasks: &'a TaskGraph,
    /// The reachability between the tasks, numbered as `tasks` numbers them.
    pub reach: &'a Reach,
}

/// Puts every value in an arena.
pub trait Place: Debug + Send + Sync {
    /// The storage of the program: an offset in its arena for each value.
    fn place(&self, input: &PlaceInput<'_>) -> Storage;
}

/// The three strategies a compilation uses.
///
/// The default is version 1: maximal chains, edges that are the transitive reduction of the data edges with the
/// b-level as priority, and best-fit placement along the order of the task graph. [`baseline`](Self::baseline) is
/// the stage design: stage layering and size classes, which the board measures version 1 against.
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

    /// Version 1: maximal chains, the reduction of the data edges ranked by b-level, best-fit offsets.
    #[must_use]
    pub fn version_1() -> Self {
        Self::new(crate::MaximalChains, crate::CriticalPath, crate::BestFit)
    }

    /// The baseline: maximal chains, stage layering (every task of a stage before every task of the next) and left-edge
    /// colouring by exact size class, mapped into arena offsets.
    #[must_use]
    pub fn baseline() -> Self {
        Self::new(crate::MaximalChains, crate::StageLayers, crate::SizeClasses)
    }
}

impl Default for Strategy {
    fn default() -> Self {
        Self::version_1()
    }
}
