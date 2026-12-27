//! [`GraphBuilder`]: the settings of a graph and its renderer.

use crate::graph::Graph;
use crate::work::{WorkQueue, WorkSender};
use crate::workers::PoolSettings;
use core::marker::PhantomData;
use std::io;
use tutti_buffers::{Float, MaxBlock};
use tutti_graph_memory::Memory;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_graph_pool::{ThreadBuilder, ThreadPoolBuildError};
use tutti_graph_render::{LogDrain, Renderer};
use tutti_units::SampleRate;

/// Chooses the settings of a new [`Graph`] and builds it.
///
/// [`Graph::builder`] makes one. Every setting has a default: 48 kHz, blocks of at most 512
/// samples, and a worker thread for each spare processor core. `F` is the sample type, `f32` or
/// `f64`.
///
/// Use it when a default does not fit your audio device, or to render offline.
///
/// # Examples
///
/// A graph for a CD-rate device that asks for 256 samples at a time:
///
/// ```
/// use tutti_graph::{Graph, MaxBlock, RenderMode, SampleRate, Samples};
///
/// let parts = Graph::<f32>::builder()
///     .sample_rate(SampleRate::HZ_44100)
///     .max_block(MaxBlock::new(Samples::new(256)).unwrap())
///     .mode(RenderMode::Offline) // No deadline: nodes may block.
///     .workers(0)
///     .memory_limit(16 * 1024 * 1024)
///     .log_capacity(64)
///     .build()?;
/// assert_eq!(parts.graph.config().sample_rate(), SampleRate::HZ_44100);
/// assert_eq!(parts.graph.config().max_block().get(), 256);
/// assert_eq!(parts.graph.config().mode(), RenderMode::Offline);
/// assert_eq!(parts.graph.memory().limit(), Some(16 * 1024 * 1024));
/// # Ok::<(), tutti_graph::GraphBuildError>(())
/// ```
#[must_use]
pub struct GraphBuilder<F: Float> {
    float: PhantomData<fn() -> F>,
    config: RenderConfig,
    pool: PoolSettings,
    memory_limit: Option<usize>,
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
            .field("memory_limit", &self.memory_limit)
            .field("log_capacity", &self.log_capacity)
            .finish()
    }
}

impl<F: Float> GraphBuilder<F> {
    /// The default room for log records, per thread that renders: 1024.
    pub const DEFAULT_LOG_CAPACITY: usize = 1024;

    /// Returns a builder with every setting at its default.
    pub(crate) fn new() -> Self {
        Self {
            float: PhantomData,
            config: RenderConfig::new(
                RenderConfig::DEFAULT_SAMPLE_RATE,
                RenderConfig::DEFAULT_MAX_BLOCK,
                RenderMode::Realtime,
            ),
            pool: PoolSettings::default(),
            memory_limit: None,
            log_capacity: Self::DEFAULT_LOG_CAPACITY,
        }
    }

    /// Sets the sample rate that every node is prepared for. The default is 48 kHz.
    ///
    /// See [`GraphBuilder`] for an example.
    pub fn sample_rate(mut self, sample_rate: SampleRate) -> Self {
        self.config = RenderConfig::new(sample_rate, self.config.max_block(), self.config.mode());
        self
    }

    /// Sets the longest block, in frames, that a node is called with. The default is 512.
    ///
    /// A longer render is cut into blocks of at most this many frames. See [`GraphBuilder`] for an
    /// example.
    pub fn max_block(mut self, max_block: MaxBlock) -> Self {
        self.config = RenderConfig::new(self.config.sample_rate(), max_block, self.config.mode());
        self
    }

    /// Sets whether blocks have a deadline. The default is [`RenderMode::Realtime`].
    ///
    /// Choose [`Offline`](RenderMode::Offline) to render to a file, where a node may block and
    /// allocate. See [`GraphBuilder`] for an example.
    pub fn mode(mut self, mode: RenderMode) -> Self {
        self.config = RenderConfig::new(self.config.sample_rate(), self.config.max_block(), mode);
        self
    }

    /// Sets the number of worker threads, besides the thread that renders.
    ///
    /// The default is the available parallelism less one, since the rendering thread works too. It
    /// is none when the system does not say. See [`GraphBuilder`] for an example.
    pub fn workers(mut self, workers: usize) -> Self {
        self.pool.workers = Some(workers);
        self
    }

    /// Sets a function that starts each worker thread, in place of the graph.
    ///
    /// Use it to give the threads their own names, priority or processor core. The function moves
    /// the [`ThreadBuilder`] to a new thread and calls [`ThreadBuilder::run`] there, which returns
    /// once the renderer is dropped.
    ///
    /// Without one, the graph starts and names its workers, and each asks for real-time priority.
    /// A refusal is counted ([`Graph::workers_without_priority`]) and the worker runs as it is.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph::Graph;
    ///
    /// let parts = Graph::<f32>::builder()
    ///     .workers(2)
    ///     .spawn_handler(|worker| {
    ///         // Set the thread's priority here, before `run`.
    ///         std::thread::Builder::new()
    ///             .name(worker.name())
    ///             .spawn(move || worker.run())?;
    ///         Ok(())
    ///     })
    ///     .build()?;
    /// // The graph started none, so it has none that were refused a priority.
    /// assert_eq!(parts.graph.workers_without_priority(), 0);
    /// # Ok::<(), tutti_graph::GraphBuildError>(())
    /// ```
    pub fn spawn_handler<H>(mut self, spawn: H) -> Self
    where
        H: FnMut(ThreadBuilder) -> io::Result<()> + Send + 'static,
    {
        self.pool.spawn = Some(Box::new(spawn));
        self
    }

    /// Caps the memory the graph uses for audio, events and delays, in bytes. The default is no
    /// cap.
    ///
    /// A [`commit`](Graph::commit) that does not fit returns an error, and the sound plays on as it
    /// was. See [`GraphBuilder`] for an example.
    pub fn memory_limit(mut self, bytes: usize) -> Self {
        self.memory_limit = Some(bytes);
        self
    }

    /// Sets how many log records each rendering thread can keep until you read them. The default
    /// is [`DEFAULT_LOG_CAPACITY`](Self::DEFAULT_LOG_CAPACITY).
    ///
    /// A record past it is counted as lost. See [`GraphBuilder`] for an example.
    pub fn log_capacity(mut self, records: usize) -> Self {
        self.log_capacity = records;
        self
    }

    /// Starts the worker threads and returns the graph, the renderer and the log.
    ///
    /// # Errors
    ///
    /// Returns [`GraphBuildError::Pool`] if more than 65535 workers are asked for, or if a worker
    /// cannot be started.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph::{Graph, GraphBuildError};
    ///
    /// assert!(Graph::<f32>::builder().workers(0).build().is_ok());
    /// let too_many = Graph::<f32>::builder().workers(70_000).build();
    /// assert!(matches!(too_many, Err(GraphBuildError::Pool(_))));
    /// ```
    pub fn build(self) -> Result<GraphParts<F>, GraphBuildError> {
        let (pool, workers) = self.pool.start()?;
        let mut memory = Memory::new();
        memory.set_limit(self.memory_limit);
        let (renderer, control, log) = Renderer::new(pool, self.config, self.log_capacity);
        let (work_sender, work_queue) = WorkSender::new_queue_ends(control.metrics().clone());
        let graph = Graph::new(control, memory, workers, work_sender);
        Ok(GraphParts {
            graph,
            work_queue,
            renderer,
            log,
        })
    }
}

/// The parts of a new graph, which [`GraphBuilder::build`] returns.
///
/// The renderer goes to the audio thread. The graph and the log stay on ordinary threads.
///
/// Drop the renderer before the graph. A worker thread returns once the renderer is dropped, and
/// dropping the graph then joins those that have returned.
///
/// # Examples
///
/// Taking the parts apart:
///
/// ```
/// use tutti_graph::{Graph, GraphParts};
///
/// let GraphParts { graph, renderer, log, .. } = Graph::<f32>::builder().workers(0).build()?;
/// # drop((renderer, graph, log));
/// # Ok::<(), tutti_graph::GraphBuildError>(())
/// ```
#[derive(Debug)]
#[must_use]
#[non_exhaustive]
pub struct GraphParts<F: Float> {
    /// The graph you edit and commit.
    pub graph: Graph<F>,
    /// The background work of the nodes, to serve on threads of your own.
    pub work_queue: WorkQueue,
    /// The renderer that plays the graph.
    pub renderer: Renderer<F>,
    /// The records the nodes log, to read on an ordinary thread.
    pub log: LogDrain,
}

/// The error of building a graph.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum GraphBuildError {
    /// The worker threads could not be set up.
    #[error(transparent)]
    Pool(#[from] ThreadPoolBuildError),
}
