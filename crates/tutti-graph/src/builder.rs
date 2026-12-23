//! [`GraphBuilder`]: the settings of a graph and its renderer.

use crate::graph::Graph;
use crate::store::MemorySettings;
use crate::workers::PoolSettings;
use core::marker::PhantomData;
use std::io;
use tutti_buffers::{Float, MaxBlock};
use tutti_graph_memory::CapacityError;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_graph_pool::{ThreadBuilder, ThreadPoolBuildError};
use tutti_graph_render::{LogDrain, Renderer};
use tutti_units::SampleRate;

/// Builds a [`Graph`] over the float `F`, its [`Renderer`] and its [`LogDrain`], with a default
/// for every setting.
///
/// The render settings ([`sample_rate`](Self::sample_rate), [`max_block`](Self::max_block),
/// [`mode`](Self::mode)) start at [`RenderConfig`]'s defaults: 48 kHz, blocks of at most 512 frames,
/// realtime.
///
/// # Examples
///
/// ```
/// use tutti_graph::{Graph, MaxBlock, SampleRate, Samples};
///
/// let parts = Graph::<f32>::builder()
///     .sample_rate(SampleRate::HZ_44100)
///     .max_block(MaxBlock::new(Samples::new(256)).unwrap())
///     .workers(0)
///     .build()?;
/// assert_eq!(parts.graph.config().max_block().get(), 256);
/// # Ok::<(), tutti_graph::GraphBuildError>(())
/// ```
#[must_use]
pub struct GraphBuilder<F: Float> {
    float: PhantomData<fn() -> F>,
    config: RenderConfig,
    pool: PoolSettings,
    memory: MemorySettings,
    log_capacity: usize,
}

impl<F: Float> core::fmt::Debug for GraphBuilder<F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("GraphBuilder")
            .field("sample_rate", &self.config.sample_rate())
            .field("max_block", &self.config.max_block())
            .field("mode", &self.config.mode())
            .field("workers", &self.pool.workers)
            .field("spawn_handler", &self.pool.spawn.is_some())
            .field("memory_capacity", &self.memory.capacity)
            .field("memory_limit", &self.memory.limit)
            .field("log_capacity", &self.log_capacity)
            .finish()
    }
}

impl<F: Float> Default for GraphBuilder<F> {
    fn default() -> Self {
        Self::new()
    }
}

impl<F: Float> GraphBuilder<F> {
    /// The records each participant of the pool holds between two drains, by default.
    pub const DEFAULT_LOG_CAPACITY: usize = 1024;

    /// A builder with every setting at its default.
    pub fn new() -> Self {
        Self {
            float: PhantomData,
            config: RenderConfig::new(
                RenderConfig::DEFAULT_SAMPLE_RATE,
                RenderConfig::DEFAULT_MAX_BLOCK,
                RenderMode::Realtime,
            ),
            pool: PoolSettings::default(),
            memory: MemorySettings::default(),
            log_capacity: Self::DEFAULT_LOG_CAPACITY,
        }
    }

    /// The sample rate every node is prepared for. The default is 48 kHz.
    pub fn sample_rate(mut self, sample_rate: SampleRate) -> Self {
        self.config = RenderConfig::new(sample_rate, self.config.max_block(), self.config.mode());
        self
    }

    /// The largest block, in frames, the renderer renders at once: a longer render is cut into
    /// blocks of at most this many, and every node is prepared for it. The default is 512.
    pub fn max_block(mut self, max_block: MaxBlock) -> Self {
        self.config = RenderConfig::new(self.config.sample_rate(), max_block, self.config.mode());
        self
    }

    /// Whether blocks arrive under realtime pressure. The default is [`RenderMode::Realtime`].
    pub fn mode(mut self, mode: RenderMode) -> Self {
        self.config = RenderConfig::new(self.config.sample_rate(), self.config.max_block(), mode);
        self
    }

    /// The pool's workers besides the thread that renders. The default is the available
    /// parallelism less one, since the rendering thread works too, or none when the system does
    /// not say.
    pub fn workers(mut self, workers: usize) -> Self {
        self.pool.workers = Some(workers);
        self
    }

    /// Starts each worker with `spawn` in place of the graph: it moves the [`ThreadBuilder`] to a
    /// thread of its own, sets the thread's priority, and calls [`ThreadBuilder::run`] there, which
    /// returns once the renderer is dropped.
    ///
    /// Without one, the graph starts, names and joins its workers, and each asks for real-time
    /// priority when it starts; a request the system refuses is counted
    /// ([`Graph::workers_without_priority`]) and the worker runs at the priority it has.
    pub fn spawn_handler<H>(mut self, spawn: H) -> Self
    where
        H: FnMut(ThreadBuilder) -> io::Result<()> + Send + 'static,
    {
        self.pool.spawn = Some(Box::new(spawn));
        self
    }

    /// The memory to make up front, in bytes, as `Vec::with_capacity` does; the memory never
    /// shrinks below it. The default is none: the first commit makes what it needs.
    pub fn memory_capacity(mut self, bytes: usize) -> Self {
        self.memory.capacity = bytes;
        self
    }

    /// A cap the memory never grows past, in bytes. A commit whose instance does not fit under it
    /// is refused by name and the running plan stays. The default is none.
    pub fn memory_limit(mut self, bytes: usize) -> Self {
        self.memory.limit = Some(bytes);
        self
    }

    /// The records each participant of the pool holds between two drains; a record past it is
    /// counted lost. The default is [`DEFAULT_LOG_CAPACITY`](Self::DEFAULT_LOG_CAPACITY).
    pub fn log_capacity(mut self, records: usize) -> Self {
        self.log_capacity = records;
        self
    }

    /// Builds the pool and the memory, and returns the graph, the renderer and the drain of the
    /// records its nodes log.
    ///
    /// # Errors
    ///
    /// [`GraphBuildError::Pool`] when the pool cannot be built or a worker not started, and
    /// [`GraphBuildError::Memory`] when the memory capacity cannot be made.
    pub fn build(self) -> Result<GraphParts<F>, GraphBuildError> {
        let (pool, workers) = self.pool.start()?;
        let memory = self.memory.make()?;
        let (renderer, control, log) = Renderer::new(pool, self.config, self.log_capacity);
        let graph = Graph::new(control, memory, self.memory.capacity, workers);
        Ok(GraphParts {
            graph,
            renderer,
            log,
        })
    }
}

/// What [`GraphBuilder::build`] makes: the two halves of a running graph and the drain of its log.
///
/// The renderer goes to the thread that renders, typically into an audio device's callback; the
/// graph and the drain stay on control threads. Drop the renderer before the graph: the graph joins
/// the workers it started, and a worker returns only once the renderer is dropped.
#[derive(Debug)]
#[must_use]
#[non_exhaustive]
pub struct GraphParts<F: Float> {
    /// The control half: the nodes and wires, and the commits that send them.
    pub graph: Graph<F>,
    /// The audio half, which renders the plan last adopted.
    pub renderer: Renderer<F>,
    /// The records the nodes log, to drain on a control thread.
    pub log: LogDrain,
}

/// A graph that cannot be built.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum GraphBuildError {
    /// The pool cannot be built, or a worker was not started.
    #[error(transparent)]
    Pool(#[from] ThreadPoolBuildError),
    /// The memory capacity cannot be made.
    #[error(transparent)]
    Memory(#[from] CapacityError),
}
