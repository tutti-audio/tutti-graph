//! [`GraphBuilder`]: the settings of a graph and its renderer.

use crate::graph::Graph;
use crate::priority::request_realtime;
use core::marker::PhantomData;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use tutti_buffers::{Float, MaxBlock};
use tutti_graph_memory::{CapacityError, Memory};
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_graph_pool::{ThreadBuilder, ThreadPoolBuildError, ThreadPoolBuilder};
use tutti_graph_render::{LogDrain, Renderer};
use tutti_units::SampleRate;

type SpawnHandler = Box<dyn FnMut(ThreadBuilder) -> io::Result<()> + Send>;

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
    sample_rate: SampleRate,
    max_block: MaxBlock,
    mode: RenderMode,
    workers: Option<usize>,
    spawn: Option<SpawnHandler>,
    memory_capacity: usize,
    memory_limit: Option<usize>,
    log_capacity: usize,
}

impl<F: Float> core::fmt::Debug for GraphBuilder<F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("GraphBuilder")
            .field("sample_rate", &self.sample_rate)
            .field("max_block", &self.max_block)
            .field("mode", &self.mode)
            .field("workers", &self.workers)
            .field("spawn_handler", &self.spawn.is_some())
            .field("memory_capacity", &self.memory_capacity)
            .field("memory_limit", &self.memory_limit)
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
            sample_rate: RenderConfig::DEFAULT_SAMPLE_RATE,
            max_block: RenderConfig::DEFAULT_MAX_BLOCK,
            mode: RenderMode::Realtime,
            workers: None,
            spawn: None,
            memory_capacity: 0,
            memory_limit: None,
            log_capacity: Self::DEFAULT_LOG_CAPACITY,
        }
    }

    /// The sample rate every node is prepared for. The default is 48 kHz.
    pub fn sample_rate(mut self, sample_rate: SampleRate) -> Self {
        self.sample_rate = sample_rate;
        self
    }

    /// The largest block, in frames, the renderer renders at once: a longer render is cut into
    /// blocks of at most this many, and every node is prepared for it. The default is 512.
    pub fn max_block(mut self, max_block: MaxBlock) -> Self {
        self.max_block = max_block;
        self
    }

    /// Whether blocks arrive under realtime pressure. The default is [`RenderMode::Realtime`].
    pub fn mode(mut self, mode: RenderMode) -> Self {
        self.mode = mode;
        self
    }

    /// The pool's workers besides the thread that renders. The default is the available
    /// parallelism less one, since the rendering thread works too, or none when the system does
    /// not say.
    pub fn workers(mut self, workers: usize) -> Self {
        self.workers = Some(workers);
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
        self.spawn = Some(Box::new(spawn));
        self
    }

    /// The memory to make up front, in bytes, as `Vec::with_capacity` does; the memory never
    /// shrinks below it. The default is none: the first commit makes what it needs.
    pub fn memory_capacity(mut self, bytes: usize) -> Self {
        self.memory_capacity = bytes;
        self
    }

    /// A cap the memory never grows past, in bytes. A commit whose instance does not fit under it
    /// is refused by name and the running plan stays. The default is none.
    pub fn memory_limit(mut self, bytes: usize) -> Self {
        self.memory_limit = Some(bytes);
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
        let config = RenderConfig::new(self.sample_rate, self.max_block, self.mode);
        let workers = self.workers.unwrap_or_else(|| {
            std::thread::available_parallelism().map_or(0, |count| count.get() - 1)
        });
        let refusals = Arc::new(AtomicUsize::new(0));
        let (started, threads) = mpsc::channel();
        let spawn = self.spawn.unwrap_or_else(|| {
            let refusals = Arc::clone(&refusals);
            Box::new(move |worker: ThreadBuilder| start_worker(worker, &refusals, &started))
        });
        let pool = ThreadPoolBuilder::new()
            .workers(workers)
            .spawn_handler(spawn)
            .build()?;
        let mut memory = if self.memory_capacity == 0 {
            Memory::new()
        } else {
            Memory::with_capacity(self.memory_capacity)?
        };
        memory.set_limit(self.memory_limit);
        let (renderer, control, log) = Renderer::new(pool, config, self.log_capacity);
        let graph = Graph::new(
            config,
            control,
            memory,
            self.memory_capacity,
            threads.try_iter().collect(),
            refusals,
        );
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

/// Starts `worker` on a named thread that asks for real-time priority, counting a refusal in
/// `refusals`, and sends the thread's handle on `started`.
fn start_worker(
    worker: ThreadBuilder,
    refusals: &Arc<AtomicUsize>,
    started: &mpsc::Sender<JoinHandle<()>>,
) -> io::Result<()> {
    let refusals = Arc::clone(refusals);
    let thread = std::thread::Builder::new()
        .name(worker.name())
        .spawn(move || {
            if !request_realtime() {
                refusals.fetch_add(1, Ordering::Relaxed);
            }
            worker.run();
        })?;
    // The receiver lives until `build` returns, after the pool has started every worker.
    let _ = started.send(thread);
    Ok(())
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
