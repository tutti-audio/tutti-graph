//! [`Graph`], the control half of a running graph.

use crate::builder::GraphBuilder;
use crate::link::Link;
use crate::nodes::Nodes;
use crate::store::Store;
use crate::workers::Workers;
use arc_lend::Collector;
use std::sync::{Mutex, PoisonError};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_memory::{AllocError, Memory};
use tutti_graph_node::{
    Alignment, AudioInput, Declaration, Node, PrepareContext, PrepareError, RenderConfig,
};
use tutti_graph_plan::{CompileError, compile};
use tutti_graph_render::{BuildError, Control, Metrics, NodeMetrics};
use tutti_graph_spec::{EditError, NodeKey, Port, Topology, Wire};
use tutti_rt_panic::{Fuse, Fused};
use tutti_rt_seqlock::Generation;

/// The control half of a running audio graph: the nodes and wires an app wants, and the commits
/// that hand them to the [`Renderer`](crate::Renderer).
///
/// An edit ([`add`](Self::add), [`add_output`](Self::add_output), [`remove`](Self::remove),
/// [`connect`](Self::connect), [`disconnect`](Self::disconnect)) changes the [`Topology`] at the
/// call and sends nothing; a refused edit changes nothing. [`commit`](Self::commit) compiles the
/// whole topology into one verified plan and sends it; the renderer adopts it whole at the start
/// of a block, so every edit made between two commits takes effect at one block boundary.
///
/// Nothing here runs on its own. An app commits when it has edited, and calls
/// [`reclaim`](Self::reclaim) now and then to free the memory the renderer let go of and the old
/// values of the cells the nodes read; in a frame
/// loop, both go in one step at the end of the frame. The records nodes log are drained apart,
/// through the [`LogDrain`](crate::LogDrain) the builder returns.
///
/// Every method takes `&self` or `&mut self` on a control thread; none waits for the audio thread.
pub struct Graph<F: Float> {
    topology: Topology,
    /// Whether an edit waits for a commit: the topology differs from what was last sent.
    edited: bool,
    nodes: Nodes<F>,
    store: Store<F>,
    link: Link<F>,
    /// The cells the nodes named, each through a weak handle. The lock is for `Sync` alone (a `Collector` is
    /// not) and only `Debug` takes it.
    cells: Mutex<Collector>,
    workers: Workers,
}

impl<F: Float> core::fmt::Debug for Graph<F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Graph")
            .field("topology", &self.topology)
            .field("config", self.link.config())
            .field("memory", self.store.memory())
            .field("committed", &self.link.sent_generation())
            .field("edited", &self.edited)
            .field(
                "cells",
                &*self.cells.lock().unwrap_or_else(PoisonError::into_inner),
            )
            .finish_non_exhaustive()
    }
}

impl<F: Float> Graph<F> {
    /// A builder with a default for every setting.
    pub fn builder() -> GraphBuilder<F> {
        GraphBuilder::new()
    }

    pub(crate) fn new(
        control: Control<F>,
        memory: Memory,
        memory_capacity: usize,
        workers: Workers,
    ) -> Self {
        Self {
            topology: Topology::new(),
            edited: false,
            nodes: Nodes::new(),
            store: Store::new(memory, memory_capacity),
            link: Link::new(control),
            cells: Mutex::new(Collector::new()),
            workers,
        }
    }

    /// Prepares `node` for the graph's configuration and adds it under `key`, and returns its
    /// declaration, from which the caller reads its ports.
    ///
    /// `prepare` runs on the calling thread, under a guard: a panic in it is caught. The cell of each
    /// reader the node builds in it ([`PrepareContext::reader`]) is named for
    /// [`reclaim`](Self::reclaim). The graph then checks the declaration ([`Declaration::check`]) and drops the processor of one
    /// that fails.
    ///
    /// # Errors
    ///
    /// [`AddError::Prepare`] when `prepare` fails or panics ([`PrepareError::Panicked`]) or the
    /// declaration fails its check ([`PrepareError::Declaration`]), and [`AddError::Edit`] with
    /// [`EditError::DuplicateNode`] when `key` is taken. Each gives `node` back; the graph is
    /// unchanged. A cell the node named before the
    /// refusal stays named, through a weak handle.
    pub fn add<N: Node<F> + 'static>(
        &mut self,
        key: NodeKey,
        node: N,
    ) -> Result<Declaration, AddError<F>> {
        let mut node: Box<dyn Node<F>> = Box::new(node);
        if self.topology.declaration(key).is_some() || self.topology.is_output(key) {
            return Err(AddError::Edit(EditError::DuplicateNode(key), node));
        }
        let config = *self.link.config();
        let cells = self.cells.get_mut().unwrap_or_else(PoisonError::into_inner);
        let mut cx = PrepareContext::new(&config, cells);
        let (declaration, processor) = match Fuse::new().run(|| node.prepare(&mut cx)) {
            Fused::Ran(Ok(prepared)) => prepared,
            Fused::Ran(Err(error)) => return Err(AddError::Prepare(error, node)),
            Fused::Panicked(_) | Fused::AlsoPanicked(_) | Fused::Skipped => {
                return Err(AddError::Prepare(PrepareError::Panicked, node));
            }
        };
        if let Err(error) = declaration.check() {
            return Err(AddError::Prepare(error.into(), node));
        }
        if let Err(error) = self.topology.add_node(key, declaration.clone()) {
            return Err(AddError::Edit(error, node));
        }
        self.nodes.insert(key, processor, &declaration);
        self.edited = true;
        Ok(declaration)
    }

    /// Adds a graph output under `key`, of the channels `map`, and returns the port wires reach it
    /// through. The renderer lends each output's frames after every block.
    ///
    /// # Errors
    ///
    /// [`EditError::DuplicateNode`] when `key` is taken; the graph is unchanged.
    pub fn add_output(
        &mut self,
        key: NodeKey,
        map: ChannelMap,
    ) -> Result<Port<AudioInput>, EditError> {
        let port = self.topology.add_output(key, map)?;
        self.edited = true;
        Ok(port)
    }

    /// Removes the node or output `key` and every wire to and from it. Its processor keeps running
    /// until the next commit is adopted, and is dropped on a control thread after.
    ///
    /// A node that asked for a [final call](Declaration::set_final_call) gets
    /// [`Processor::end`](crate::Processor::end) in one last block over the wires as they were,
    /// so the plan of that commit is adopted one block later than another would be.
    ///
    /// # Errors
    ///
    /// [`EditError::UnknownNode`] when there is no such node or output; the graph is unchanged.
    #[must_use = "a removal of a key that is not in the graph is refused"]
    pub fn remove(&mut self, key: NodeKey) -> Result<(), EditError> {
        self.topology.remove(key)?;
        self.nodes.remove(key);
        self.edited = true;
        Ok(())
    }

    /// Adds `wire`. Wires into one input sum.
    ///
    /// # Errors
    ///
    /// The [`EditError`] of [`Topology::connect`]: an unknown node or port, a channel map that
    /// differs, a wire already there or a cycle. The graph is unchanged.
    pub fn connect(&mut self, wire: Wire) -> Result<(), EditError> {
        self.topology.connect(wire)?;
        self.edited = true;
        Ok(())
    }

    /// Removes `wire`, and returns whether it was there.
    ///
    /// When `wire` is an event wire out of a node that asked for a
    /// [final call](Declaration::set_final_call) and stays, the node
    /// [releases](crate::Processor::release) over it in one last block of the plan that has it, so
    /// the plan of the next commit is adopted one block later than another would be.
    ///
    /// # Errors
    ///
    /// [`EditError::UnknownNode`] or [`EditError::UnknownPort`] when `wire` names what the graph
    /// does not have; the graph is unchanged.
    pub fn disconnect(&mut self, wire: Wire) -> Result<bool, EditError> {
        let removed = self.topology.disconnect(wire)?;
        self.edited |= removed;
        Ok(removed)
    }

    /// Sends the graph as it stands to the renderer, and returns the ticket of what was sent:
    /// once [`is_running`](Self::is_running) answers `true` for it, every edit made before this
    /// call is heard.
    ///
    /// With no edit since the last commit it sends nothing and returns the last ticket. It takes
    /// back and frees each instance the renderer replaced, which the next send needs; the rest of
    /// what the renderer let go of waits for [`reclaim`](Self::reclaim).
    ///
    /// # Errors
    ///
    /// [`CommitError::InFlight`] while the last commit is not adopted, [`CommitError::Compile`] and
    /// [`CommitError::Build`] when the plan cannot be made or placed in memory (under the memory
    /// limit, `Build(Alloc(NoRoom))`), and [`CommitError::Disconnected`] once the renderer is
    /// dropped. On an error nothing is sent, the running plan stays, and the edits wait for the
    /// next commit.
    pub fn commit(&mut self) -> Result<Generation, CommitError> {
        if !self.edited {
            return Ok(self.link.sent_generation());
        }
        self.send()
    }

    /// Sends the graph again with its tasks ordered by the time each node took when last called,
    /// edited or not, and returns the ticket of what was sent.
    ///
    /// The order of the tasks decides how the work is shared among the pool's threads, never what
    /// they compute: a render is the same, bit for bit, in any order. A commit orders by the same
    /// times; this re-sorts a graph that is not edited, as the times change.
    ///
    /// # Errors
    ///
    /// As [`commit`](Self::commit).
    pub fn rebalance(&mut self) -> Result<Generation, CommitError> {
        self.send()
    }

    /// Frees what the renderer let go of: instances, lines, and old values of the cells the nodes
    /// read; past the memory capacity, also the arenas nothing points into.
    ///
    /// In this order:
    ///
    /// 1. It takes back and frees the instances the renderer replaced. The last instance to run a
    ///    removed node drops its processor here, and with it the processor's readers.
    /// 2. It reclaims each cell a node named ([`PrepareContext::reader`]), so a value only such a
    ///    reader kept is freed by this call. A cell whose every handle is dropped is forgotten.
    /// 3. It frees the delay lines nothing reads any more.
    /// 4. It shrinks the memory to its capacity.
    ///
    /// It sends nothing and waits for nothing. An app calls it now and then, as once per frame;
    /// until it does, the memory stays taken and is not used again, and an old value of a cell
    /// stays until the cell's next publish.
    ///
    /// # Panics
    ///
    /// If the destructor of an old value of a cell panics, once every cell is reclaimed, as
    /// `arc_lend::Collector::tick` does. The lines and the memory wait for the next call.
    pub fn reclaim(&mut self) {
        self.link.take_back(&mut self.store);
        self.link.record_adoption();
        // After the take-back, which drops the readers of the processors it frees. What a cell
        // still keeps is its readers' business, so the count is not read.
        let _ = self
            .cells
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .tick();
        self.store.reclaim();
    }

    /// Whether the renderer has adopted the plan of `generation`, or a later one.
    #[must_use]
    pub fn is_running(&self, generation: Generation) -> bool {
        self.link
            .metrics()
            .running_generation()
            .has_reached(generation)
    }

    /// The latency of the plan last committed: the arrival of its latest output, which every
    /// output is aligned to. It is heard once that plan [is adopted](Self::is_running).
    #[must_use]
    pub fn output_latency(&self) -> Alignment {
        self.link.sent_alignment()
    }

    /// The nodes and wires the graph holds, edits included that wait for a commit.
    #[must_use]
    pub fn topology(&self) -> &Topology {
        &self.topology
    }

    /// The configuration every node was prepared for.
    #[must_use]
    pub const fn config(&self) -> &RenderConfig {
        self.link.config()
    }

    /// The metrics of the node `key`, or `None` when there is no such node.
    #[must_use]
    pub fn node_metrics(&self, key: NodeKey) -> Option<&NodeMetrics> {
        self.nodes.metrics(key)
    }

    /// The renderer's metrics.
    #[must_use]
    pub const fn metrics(&self) -> &Metrics {
        self.link.metrics()
    }

    /// The memory the instances live in: its capacity, what is allocated and its limit.
    #[must_use]
    pub const fn memory(&self) -> &Memory {
        self.store.memory()
    }

    /// Adds room for at least `bytes` more in one range now, as `Vec::reserve` does, so a commit
    /// that needs it does not grow the memory.
    ///
    /// # Errors
    ///
    /// The [`AllocError`] of [`Memory::try_reserve_range`]: past the memory limit, or refused by
    /// the system.
    pub fn reserve(&mut self, bytes: usize) -> Result<(), AllocError> {
        self.store.reserve(bytes)
    }

    /// The workers the graph started whose request for real-time priority the system refused.
    #[must_use]
    pub fn workers_without_priority(&self) -> usize {
        self.workers.without_priority()
    }

    /// Compiles the topology, builds its instance and sends it.
    fn send(&mut self) -> Result<Generation, CommitError> {
        if self.link.is_pending() {
            return Err(CommitError::InFlight);
        }
        self.link.take_back(&mut self.store);
        self.link.record_adoption();
        let (generation, pending) = self
            .link
            .prepare(&self.topology, |key| self.nodes.add_of(key));
        let plan = compile(&self.topology, pending.lifetimes(), &self.nodes.weights())?;
        let instance =
            self.store
                .build(plan, self.link.control(), &self.nodes.handles(), generation)?;
        self.link.send(instance, pending, &mut self.store)?;
        self.edited = false;
        Ok(generation)
    }
}

/// A node [`Graph::add`] refused, with the node given back.
///
/// The node is `Send` and not `Sync`, so the error is too: `?` does not turn it into a
/// `Box<dyn Error + Send + Sync>`. Take the node back with [`into_node`](Self::into_node), or keep
/// the error on the thread that made it.
#[derive(thiserror::Error)]
#[non_exhaustive]
pub enum AddError<F: Float> {
    /// The node's `prepare` failed, or panicked ([`PrepareError::Panicked`]).
    #[error("the node could not be prepared")]
    Prepare(#[source] PrepareError, Box<dyn Node<F>>),
    /// The graph refused the node's key.
    #[error("the node could not be added")]
    Edit(#[source] EditError, Box<dyn Node<F>>),
}

impl<F: Float> AddError<F> {
    /// The node, given back.
    #[must_use]
    pub fn into_node(self) -> Box<dyn Node<F>> {
        match self {
            Self::Prepare(_, node) | Self::Edit(_, node) => node,
        }
    }
}

impl<F: Float> core::fmt::Debug for AddError<F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Prepare(error, _) => f
                .debug_tuple("Prepare")
                .field(error)
                .finish_non_exhaustive(),
            Self::Edit(error, _) => f.debug_tuple("Edit").field(error).finish_non_exhaustive(),
        }
    }
}

/// A commit that sent nothing. The running plan stays and the edits wait for the next commit.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CommitError {
    /// The plan of the last commit is not adopted yet: at most one is on its way.
    #[error("the last commit is not adopted yet")]
    InFlight,
    /// The renderer is dropped.
    #[error("the renderer is dropped")]
    Disconnected,
    /// The topology could not be compiled.
    #[error(transparent)]
    Compile(#[from] CompileError),
    /// The plan's instance could not be built: under the memory limit, `Alloc(NoRoom)`.
    #[error(transparent)]
    Build(#[from] BuildError),
}
