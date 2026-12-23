//! [`Renderer`], the audio half of a graph, and [`Control`], the control side's end of it.

use crate::instance::Instance;
use crate::log::LogDrain;
use crate::run::{BlockContext, Participant};
use std::sync::Arc;
use tutti_buffers::{Float, Planes};
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_graph_pool::{PerThread, ThreadPool};
use tutti_graph_spec::NodeKey;
use tutti_rt_log::{LevelFilter, MaxLevel};
use tutti_rt_metrics::{Gauge, GaugeWriter, SharedCounter, gauge};
use tutti_rt_scope::RealtimeScope;
use tutti_rt_seqlock::Generation;
use tutti_rt_slot::{Returned, SlotReceiver, SlotSender, slot};
use tutti_units::{Frame, Samples};

/// The audio half of a graph: it renders the instance the control side sent last, block by block,
/// over its thread pool.
///
/// It allocates, frees, locks and waits on nothing while it renders. The instance it replaces goes
/// back to the control side whole, through [`Control::take_back`].
pub struct Renderer<F: Float> {
    receiver: SlotReceiver<Box<Instance<F>>>,
    adopted_writer: GaugeWriter<Generation>,
    config: RenderConfig,
    clock: Clock,
    threads: Threads,
    counters: Counters,
}

/// The rendered frames and the gauge the control side reads them from.
struct Clock {
    /// The first frame of the next block.
    frame: Frame,
    published: GaugeWriter<u64>,
}

impl Clock {
    /// Moves past a block of `frames` frames and publishes the new frame.
    fn advance(&mut self, frames: Samples) {
        self.frame = Frame::new(self.frame.get() + frames.get() as u64);
        self.published.set(self.frame.get());
    }
}

/// The pool a block is shared over, what each of its participants keeps, and the log level they
/// set.
struct Threads {
    pool: ThreadPool,
    participants: PerThread<Participant>,
    max_level: Arc<MaxLevel>,
}

/// The counts the tasks of a block add to.
pub(crate) struct Counters {
    /// The calls of idle nodes skipped.
    pub(crate) skipped: SharedCounter<u64>,
    /// The events a delay line could not keep or a delay could not hold.
    pub(crate) lost_line_events: SharedCounter<u64>,
}

impl<F: Float> core::fmt::Debug for Renderer<F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Renderer")
            .field("frame", &self.clock.frame)
            .finish_non_exhaustive()
    }
}

/// The control side's end of a [`Renderer`]: it sends instances, takes the replaced ones back and
/// reads the renderer's metrics.
pub struct Control<F: Float> {
    sender: SlotSender<Box<Instance<F>>>,
    metrics: Metrics,
    /// The configuration the renderer was made with.
    config: RenderConfig,
}

impl<F: Float> core::fmt::Debug for Control<F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Control")
            .field("metrics", &self.metrics)
            .finish_non_exhaustive()
    }
}

/// What the control side reads of a renderer, written by the audio thread. Each `Clone` reads the
/// same cells.
#[derive(Clone, Debug)]
pub struct Metrics {
    frames: Gauge<u64>,
    adopted: Gauge<Generation>,
    skipped: SharedCounter<u64>,
    lost_line_events: SharedCounter<u64>,
}

impl Metrics {
    /// The frames rendered since the renderer was made.
    #[must_use]
    pub fn frames_rendered(&self) -> u64 {
        self.frames.get()
    }

    /// The ticket of the instance the renderer runs, published after it adopted it.
    #[must_use]
    pub fn running_generation(&self) -> Generation {
        self.adopted.get()
    }

    /// The calls of nodes skipped because the node was idle and its inputs silent, since the
    /// renderer was made: cumulative, never reset on read.
    #[must_use]
    pub fn skipped_calls(&self) -> u64 {
        self.skipped.get()
    }

    /// The events a delay line could not keep or a delay could not hold, since the renderer was
    /// made: cumulative, never reset on read. A source within its rate loses none.
    #[must_use]
    pub fn lost_line_events(&self) -> u64 {
        self.lost_line_events.get()
    }
}

impl<F: Float> Renderer<F> {
    /// A renderer that runs over `pool`, for blocks of `config`, its control end, and the drain of
    /// the records its nodes log.
    ///
    /// Each participant of the pool logs into a ring of `log_capacity` records, at the level the
    /// [`LogDrain`] sets, read when a block starts; until the app sets one it is
    /// [`WARN`](LevelFilter::WARN). The renderer has no instance until the control end sends one; a
    /// block it renders before that has no output.
    #[must_use = "the renderer renders nothing and the control end sends nothing unless both are kept"]
    pub fn new(
        pool: ThreadPool,
        config: RenderConfig,
        log_capacity: usize,
    ) -> (Self, Control<F>, LogDrain) {
        let max_level = Arc::new(MaxLevel::new(LevelFilter::WARN));
        let (sender, receiver) = slot();
        let mut logs = Vec::with_capacity(pool.participants());
        let participants = pool.per_thread(|| {
            let (sender, receiver) = tutti_rt_log::channel(log_capacity);
            logs.push(receiver);
            Participant {
                sender,
                log_level_block: u64::MAX,
            }
        });
        let (published, frames) = gauge(0u64);
        let (adopted_writer, adopted) = gauge(Generation::new(0));
        let counters = Counters {
            skipped: SharedCounter::new(),
            lost_line_events: SharedCounter::new(),
        };
        let metrics = Metrics {
            frames,
            adopted,
            skipped: counters.skipped.clone(),
            lost_line_events: counters.lost_line_events.clone(),
        };
        let renderer = Self {
            receiver,
            adopted_writer,
            config,
            clock: Clock {
                frame: Frame::new(0),
                published,
            },
            threads: Threads {
                pool,
                participants,
                max_level: Arc::clone(&max_level),
            },
            counters,
        };
        let control = Control {
            sender,
            metrics,
            config,
        };
        let drain = LogDrain::new(logs, max_level);
        (renderer, control, drain)
    }

    /// Renders `frames` frames, as blocks of at most the largest block of the configuration.
    ///
    /// After each block, `outputs` is called once for each output of the graph, with the offset of
    /// the block in this call, the output's key and its frames. Zero frames render nothing.
    ///
    /// Every participant, the calling thread and each worker, works with denormal floats flushed
    /// to zero. Prepared [`Realtime`](RenderMode::Realtime), each works inside a
    /// [`RealtimeScope`], so a checking allocator or lock refuses an allocation, a free or a wait
    /// there; prepared [`Offline`](RenderMode::Offline), a node may block and allocate.
    pub fn render(
        &mut self,
        frames: Samples,
        mut outputs: impl FnMut(Samples, NodeKey, Planes<'_, F>),
    ) {
        let _scope = self.is_realtime().then(RealtimeScope::enter);
        flush_denormals::with_no_denormals(|| {
            let largest = self.config.max_block().samples().get();
            let total = frames.get();
            let mut done = 0;
            while done < total {
                let block = Samples::new((total - done).min(largest));
                self.render_block(block, Samples::new(done), &mut outputs);
                done += block.get();
            }
        });
    }

    /// Whether the graph was prepared to render in real time.
    fn is_realtime(&self) -> bool {
        self.config.mode() == RenderMode::Realtime
    }

    fn render_block(
        &mut self,
        frames: Samples,
        offset: Samples,
        outputs: &mut impl FnMut(Samples, NodeKey, Planes<'_, F>),
    ) {
        // The new instance, if one was sent, replaces the old one, which goes back whole; it takes
        // the old one's rate windows and line contents before any task runs.
        let realtime = self.is_realtime();
        let (start, lost) = (self.clock.frame.get(), &self.counters.lost_line_events);
        let Some(instance) = self
            .receiver
            .receive(|_| {}, |old, new| new.adopt(old, start, lost))
        else {
            return;
        };
        let instance: &Instance<F> = instance;
        self.adopted_writer.set(instance.generation());
        let level = self.threads.max_level.get();
        let block = BlockContext {
            start: self.clock.frame,
            frames,
            counters: &self.counters,
        };
        self.threads.pool.for_each_with_thread(
            &instance.schedule,
            &mut self.threads.participants,
            |participant, task| {
                // The calling thread is already marked and flushed; a worker is marked and flushed
                // here, for the length of the task, since the mode and the mark are per thread.
                let _scope = realtime.then(RealtimeScope::enter);
                flush_denormals::with_no_denormals(|| {
                    // A block's start frame tells it apart: the clock advances only past a block
                    // that ran, and every block has a frame.
                    let start = block.start.get();
                    if participant.log_level_block != start {
                        participant.log_level_block = start;
                        tutti_rt_log::set_max_level(level);
                    }
                    instance.run_task(participant, task, block);
                });
            },
        );
        self.clock.advance(frames);
        instance.lend_outputs(offset, frames, outputs);
    }
}

impl<F: Float> Control<F> {
    /// Sends `instance` to the renderer, which adopts it at its next block.
    ///
    /// # Errors
    ///
    /// `instance` back when one sent earlier is not adopted yet, or when it was built
    /// ([`Instance::new`]) through the control end of a renderer of another largest block.
    pub fn send(&mut self, instance: Box<Instance<F>>) -> Result<(), Box<Instance<F>>> {
        // This renderer cuts its own blocks, which the instance's values must be as long as.
        if instance.arenas.block != self.config.max_block().samples().get() {
            return Err(instance);
        }
        self.sender.send(instance)
    }

    /// Whether an instance sent is not yet adopted: a send is refused until it is.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.sender.is_pending()
    }

    /// An instance the renderer gave back: one it replaced, or each one it had once it is dropped.
    pub fn take_back(&mut self) -> Option<Box<Instance<F>>> {
        self.sender.take_back().map(Returned::into_inner)
    }

    /// The configuration the renderer renders with: what every node of an instance sent to it is
    /// prepared for.
    #[must_use]
    pub const fn config(&self) -> &RenderConfig {
        &self.config
    }

    /// The renderer's metrics.
    #[must_use]
    pub const fn metrics(&self) -> &Metrics {
        &self.metrics
    }
}
