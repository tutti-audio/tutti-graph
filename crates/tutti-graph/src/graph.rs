//! [`Graph`], the control half of a running graph.

use crate::builder::GraphBuilder;
use crate::lifetime::{AddNumbers, WireHistory};
use core::time::Duration;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_memory::{AllocError, Memory};
use tutti_graph_node::{Alignment, AudioInput, Declaration, Node, PrepareError, RenderConfig};
use tutti_graph_plan::{CompileError, Weights, compile};
use tutti_graph_render::{
    BuildError, Control, Instance, LineStorage, Metrics, NodeHandle, NodeMetrics, NodeState,
};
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
/// [`reclaim`](Self::reclaim) now and then to free the memory the renderer let go of; in a frame
/// loop, both go in one step at the end of the frame. The records nodes log are drained apart,
/// through the [`LogDrain`](crate::LogDrain) the builder returns.
///
/// Every method takes `&self` or `&mut self` on a control thread; none waits for the audio thread.
pub struct Graph<F: Float> {
    topology: Topology,
    config: RenderConfig,
    nodes: BTreeMap<NodeKey, Entry<F>>,
    memory: Memory,
    memory_capacity: usize,
    lines: LineStorage<F>,
    control: Control<F>,
    /// The ticket and alignment of the plan last sent.
    committed: Committed,
    /// The last ticket handed out.
    last_ticket: Generation,
    /// Whether an edit waits for a commit.
    edited: bool,
    /// The number of each node's add.
    add_numbers: AddNumbers,
    /// How many nodes were added.
    add_count: u64,
    wires: WireHistory,
    threads: Vec<JoinHandle<()>>,
    workers_without_priority: Arc<AtomicUsize>,
}

/// A node of the graph: its state, which every instance that runs it shares, and its metrics.
struct Entry<F: Float> {
    handle: NodeHandle<F>,
    metrics: NodeMetrics,
}

/// What the graph keeps of the plan it sent last.
#[derive(Debug)]
struct Committed {
    generation: Generation,
    alignment: Alignment,
}

impl<F: Float> core::fmt::Debug for Graph<F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Graph")
            .field("topology", &self.topology)
            .field("config", &self.config)
            .field("memory", &self.memory)
            .field("committed", &self.committed.generation)
            .field("edited", &self.edited)
            .finish_non_exhaustive()
    }
}

impl<F: Float> Graph<F> {
    /// A builder with a default for every setting.
    pub fn builder() -> GraphBuilder<F> {
        GraphBuilder::new()
    }

    pub(crate) fn new(
        config: RenderConfig,
        control: Control<F>,
        memory: Memory,
        memory_capacity: usize,
        threads: Vec<JoinHandle<()>>,
        workers_without_priority: Arc<AtomicUsize>,
    ) -> Self {
        Self {
            topology: Topology::new(),
            config,
            nodes: BTreeMap::new(),
            memory,
            memory_capacity,
            lines: LineStorage::new(),
            control,
            committed: Committed {
                generation: Generation::new(0),
                alignment: Alignment::ZERO,
            },
            last_ticket: Generation::new(0),
            edited: false,
            add_numbers: AddNumbers::new(),
            add_count: 0,
            wires: WireHistory::default(),
            threads,
            workers_without_priority,
        }
    }

    /// Prepares `node` for the graph's configuration and adds it under `key`, and returns its
    /// declaration, from which the caller reads its ports.
    ///
    /// `prepare` runs on the calling thread, under a guard: a panic in it is caught. The graph then
    /// checks the declaration ([`Declaration::check`]) and drops the processor of one that fails.
    ///
    /// # Errors
    ///
    /// [`AddError::Prepare`] when `prepare` fails or panics or the declaration fails its check
    /// ([`PrepareError::Declaration`]), and [`AddError::Edit`] with
    /// [`EditError::DuplicateNode`] when `key` is taken. Each gives `node` back; the graph is
    /// unchanged.
    pub fn add<N: Node<F> + 'static>(
        &mut self,
        key: NodeKey,
        node: N,
    ) -> Result<Declaration, AddError<F>> {
        let mut node: Box<dyn Node<F>> = Box::new(node);
        if self.topology.declaration(key).is_some() || self.topology.is_output(key) {
            return Err(AddError::Edit(EditError::DuplicateNode(key), node));
        }
        let config = self.config;
        let (declaration, processor) = match Fuse::new().run(|| node.prepare(&config)) {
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
        self.add_count += 1;
        self.add_numbers.insert(key, self.add_count);
        let (state, metrics) = NodeState::new(processor);
        self.nodes.insert(
            key,
            Entry {
                handle: state.into_handle(),
                metrics,
            },
        );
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
    /// # Errors
    ///
    /// [`EditError::UnknownNode`] when there is no such node or output; the graph is unchanged.
    #[must_use = "a removal of a key that is not in the graph is refused"]
    pub fn remove(&mut self, key: NodeKey) -> Result<(), EditError> {
        self.topology.remove(key)?;
        self.nodes.remove(&key);
        self.add_numbers.remove(&key);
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
            return Ok(self.committed.generation);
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

    /// Frees what the renderer let go of: the instances it replaced, the delay lines nothing reads
    /// any more and, past the memory capacity, the arenas nothing points into.
    ///
    /// It sends nothing and waits for nothing. An app calls it now and then, as once per frame;
    /// until it does, the memory stays taken and is not used again.
    pub fn reclaim(&mut self) {
        self.take_back();
        self.record_adoption();
        // A line is given back only by the memory that made it, which is the graph's.
        let _ = self.lines.reclaim(&mut self.memory);
        self.memory.shrink_to(self.memory_capacity);
    }

    /// Whether the renderer has adopted the plan of `generation`, or a later one.
    #[must_use]
    pub fn is_running(&self, generation: Generation) -> bool {
        self.control
            .metrics()
            .running_generation()
            .has_reached(generation)
    }

    /// The latency of the plan last committed: the arrival of its latest output, which every
    /// output is aligned to. It is heard once that plan [is adopted](Self::is_running).
    #[must_use]
    pub fn output_latency(&self) -> Alignment {
        self.committed.alignment
    }

    /// The nodes and wires the graph holds, edits included that wait for a commit.
    #[must_use]
    pub fn topology(&self) -> &Topology {
        &self.topology
    }

    /// The configuration every node was prepared for.
    #[must_use]
    pub const fn config(&self) -> &RenderConfig {
        &self.config
    }

    /// The metrics of the node `key`, or `None` when there is no such node.
    #[must_use]
    pub fn node_metrics(&self, key: NodeKey) -> Option<&NodeMetrics> {
        self.nodes.get(&key).map(|entry| &entry.metrics)
    }

    /// The renderer's metrics.
    #[must_use]
    pub const fn metrics(&self) -> &Metrics {
        self.control.metrics()
    }

    /// The memory the instances live in: its capacity, what is allocated and its limit.
    #[must_use]
    pub const fn memory(&self) -> &Memory {
        &self.memory
    }

    /// Adds room for at least `bytes` more in one range now, as `Vec::reserve` does, so a commit
    /// that needs it does not grow the memory.
    ///
    /// # Errors
    ///
    /// The [`AllocError`] of [`Memory::try_reserve_range`]: past the memory limit, or refused by
    /// the system.
    pub fn reserve(&mut self, bytes: usize) -> Result<(), AllocError> {
        self.memory.try_reserve_range(bytes)
    }

    /// The workers the graph started whose request for real-time priority the system refused.
    #[must_use]
    pub fn workers_without_priority(&self) -> usize {
        self.workers_without_priority.load(Ordering::Relaxed)
    }

    /// Compiles the topology, builds its instance and sends it.
    fn send(&mut self) -> Result<Generation, CommitError> {
        if self.control.is_pending() {
            return Err(CommitError::InFlight);
        }
        self.take_back();
        self.record_adoption();
        let frames = self.control.metrics().frames_rendered();
        let generation = Generation::new(self.last_ticket.get().wrapping_add(1));
        let next = self.wires.prepare(
            &self.topology,
            &self.add_numbers,
            self.committed.generation,
            generation,
            frames,
            self.config.max_block().samples(),
        );
        let plan = compile(&self.topology, next.lifetimes(), &self.measured_weights())?;
        let instance = Instance::new(
            plan.clone(),
            &self.config,
            &self.node_handles(),
            &mut self.lines,
            &mut self.memory,
            generation,
        )?;
        if let Err(instance) = self.control.send(Box::new(instance)) {
            // No send is pending, so the renderer is gone. Its memory is the graph's own.
            let _ = instance.free(&mut self.memory);
            return Err(CommitError::Disconnected);
        }
        self.last_ticket = generation;
        self.wires.commit(next, &plan);
        self.committed = Committed {
            generation,
            alignment: plan.alignment(),
        };
        self.edited = false;
        Ok(generation)
    }

    /// The time each node's last call took, for the nodes that were measured: the compiler's weights.
    fn measured_weights(&self) -> Weights {
        self.nodes
            .iter()
            .filter_map(|(&key, entry)| {
                let seconds = entry.metrics.last_call_time().get();
                let time = Duration::try_from_secs_f64(seconds).ok()?;
                (!time.is_zero()).then_some((key, time))
            })
            .collect()
    }

    /// The state of each node, shared with every instance that runs it.
    fn node_handles(&self) -> BTreeMap<NodeKey, NodeHandle<F>> {
        self.nodes
            .iter()
            .map(|(&key, entry)| (key, Arc::clone(&entry.handle)))
            .collect()
    }

    /// Takes back and frees each instance the renderer gave back.
    fn take_back(&mut self) {
        while let Some(instance) = self.control.take_back() {
            // Every instance was made in the graph's memory, so it frees there.
            let _ = instance.free(&mut self.memory);
        }
    }

    /// Fixes the adoption frame of each draining wire whose replacing plan is adopted.
    fn record_adoption(&mut self) {
        let metrics = self.control.metrics();
        let adopted = metrics.running_generation();
        // Read after the generation: the frames are those of the adoption block or later.
        let frames = metrics.frames_rendered();
        self.wires.record_adoption(adopted, frames);
    }
}

impl<F: Float> Drop for Graph<F> {
    /// Joins each worker the graph started that has returned; a worker still running returns once
    /// the renderer is dropped, and is left to.
    fn drop(&mut self) {
        for thread in self.threads.drain(..) {
            if thread.is_finished() {
                let _ = thread.join();
            }
        }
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
