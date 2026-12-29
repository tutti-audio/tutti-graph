//! [`Renderer`], the audio half of a graph, and [`Control`], the control side's end of it.

use crate::instance::Instance;
use crate::log::LogDrain;
use crate::run::{BlockContext, Participant};
use std::sync::Arc;
use tutti_buffers::{Float, Planes};
use tutti_graph_node::{
    RenderConfig, RenderMode, Running, RunningReader, RunningWriter, running_gauge,
};
use tutti_graph_pool::{PerThread, ThreadPool};
use tutti_graph_spec::NodeKey;
use tutti_rt_log::{LevelFilter, MaxLevel};
use tutti_rt_metrics::{
    Gauge, GaugeWriter, SharedCounter, SharedCounterWriter, gauge, shared_counter,
};
use tutti_rt_scope::RealtimeScope;
use tutti_rt_slot::{Returned, SlotReceiver, SlotSender, slot};
use tutti_units::{Frame, Samples};

/// Plays a graph on the audio thread.
///
/// It renders the [`Instance`] that its [`Control`] sent last, block by block, over a thread pool.
/// While it renders, it allocates, frees, locks and waits on nothing. The instance it replaces goes
/// back through [`Control::take_back`].
///
/// The same graph gives the same output, sample for sample, on any number of threads.
///
/// A node is skipped while it says it is idle and its inputs are silent. A node that panics is not
/// called again, and its outputs are silent from then on.
///
/// # Examples
///
/// See the [crate's quick start](crate#quick-start) for an example.
pub struct Renderer<F: Float> {
    receiver: SlotReceiver<Box<Instance<F>>>,
    /// The generation that runs and the first frame rendered with it.
    running_writer: RunningWriter,
    config: RenderConfig,
    clock: Clock,
    threads: Threads,
    counters: Counters,
    /// Whether the instance adopted has not rendered yet, because the block that adopted it was the
    /// last of the one it replaced. It renders a block before another instance is received.
    is_new_instance_unrendered: bool,
    /// The generation last published.
    published_generation: u32,
}

/// The rendered frames and the gauge the control side reads them from.
struct Clock {
    /// The first frame of the next block.
    frame: Frame,
    frame_gauge: GaugeWriter<u64>,
}

impl Clock {
    /// Moves past a block of `frames` frames and publishes the new frame.
    fn advance(&mut self, frames: Samples) {
        self.frame = Frame::new(self.frame.get() + frames.get() as u64);
        self.frame_gauge.set(self.frame.get());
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
    pub(crate) skipped: SharedCounterWriter<u64>,
    /// The events a delay line could not keep or a delay could not hold.
    pub(crate) lost_line_events: SharedCounterWriter<u64>,
}

impl<F: Float> core::fmt::Debug for Renderer<F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Renderer")
            .field("frame", &self.clock.frame)
            .finish_non_exhaustive()
    }
}

/// The ordinary thread's end of a [`Renderer`].
///
/// It sends new instances, takes replaced ones back and reads the renderer's [`Metrics`].
///
/// # Examples
///
/// See the [crate's quick start](crate#quick-start) for an example.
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

/// Counts and readings of a [`Renderer`], written by the audio thread.
///
/// Every clone reads the same values.
#[derive(Clone, Debug)]
pub struct Metrics {
    frames: Gauge<u64>,
    running: RunningReader,
    skipped: SharedCounter<u64>,
    lost_line_events: SharedCounter<u64>,
}

impl Metrics {
    /// Returns the number of frames rendered since the renderer was made.
    #[must_use]
    pub fn frames_rendered(&self) -> u64 {
        self.frames.get()
    }

    /// Returns the ticket of the instance that the renderer is playing, and the first frame it
    /// played. Before the first one, both are zero.
    ///
    /// # Examples
    ///
    /// See the [crate's quick start](crate#quick-start) for an example.
    #[must_use]
    pub fn running(&self) -> Running {
        self.running.get()
    }

    /// Returns the reader of [`running`](Self::running), for code that keeps it apart from these
    /// metrics.
    ///
    /// It says that nothing more will come once the renderer is dropped.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::RenderConfig;
    /// use tutti_graph_pool::ThreadPoolBuilder;
    /// use tutti_graph_render::Renderer;
    ///
    /// let pool = ThreadPoolBuilder::new().build()?;
    /// let (renderer, control, _log) = Renderer::<f32>::new(pool, RenderConfig::default(), 16);
    /// let running = control.metrics().running_reader();
    /// assert_eq!(running.get(), control.metrics().running());
    /// drop(renderer);
    /// assert!(running.is_closed());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn running_reader(&self) -> RunningReader {
        self.running.clone()
    }

    /// Returns how many calls of idle nodes were skipped.
    ///
    /// A node is skipped when it said it was idle and its inputs are silent. The count only grows.
    #[must_use]
    pub fn skipped_calls(&self) -> u64 {
        self.skipped.get()
    }

    /// Returns how many events a delay could not keep.
    ///
    /// The count only grows. A source that stays within its rate loses none for as long as it
    /// keeps its state. A node given a new state under the same key may send up to its rate again
    /// at once, and a delay line with no room for those events loses them.
    #[must_use]
    pub fn lost_line_events(&self) -> u64 {
        self.lost_line_events.get()
    }
}

impl<F: Float> Renderer<F> {
    /// Creates a renderer over `pool`, its control end, and the log of its nodes.
    ///
    /// Each thread of the pool keeps up to `log_capacity` log records until they are read, and
    /// counts the ones past that as lost. Only warnings and errors are logged until
    /// [`LogDrain::set_max_level`] says otherwise.
    ///
    /// A block rendered before the first instance arrives calls no output.
    ///
    /// # Examples
    ///
    /// See the [crate's quick start](crate#quick-start) for an example.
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
        let (frame_gauge, frames) = gauge(0u64);
        let (running_writer, running) = running_gauge();
        let (skipped_writer, skipped) = shared_counter();
        let (lost_line_events_writer, lost_line_events) = shared_counter();
        let counters = Counters {
            skipped: skipped_writer,
            lost_line_events: lost_line_events_writer,
        };
        let metrics = Metrics {
            frames,
            running,
            skipped,
            lost_line_events,
        };
        let renderer = Self {
            receiver,
            running_writer,
            config,
            clock: Clock {
                frame: Frame::new(0),
                frame_gauge,
            },
            threads: Threads {
                pool,
                participants,
                max_level: Arc::clone(&max_level),
            },
            counters,
            is_new_instance_unrendered: false,
            published_generation: 0,
        };
        let control = Control {
            sender,
            metrics,
            config,
        };
        let drain = LogDrain::new(logs, max_level);
        (renderer, control, drain)
    }

    /// Returns the sample rate, largest block and mode that the renderer was made with.
    #[must_use]
    pub const fn config(&self) -> &RenderConfig {
        &self.config
    }

    /// Returns the number of frames rendered, which is also the first frame of the next block.
    ///
    /// Blocks rendered before the first instance arrives do not count. [`Metrics::frames_rendered`]
    /// reads the same number from another thread.
    #[must_use]
    pub const fn frames_rendered(&self) -> u64 {
        self.clock.frame.get()
    }

    /// Renders `frames` frames.
    ///
    /// The frames are cut into blocks no longer than the configuration's largest block. After each
    /// block, `outputs` is called once per output of the graph, with the block's position in this
    /// call, the output's key and its samples. Zero frames render nothing.
    ///
    /// A new instance is taken at the start of a block.
    ///
    /// While they work, all threads round denormal numbers (tiny floats that are slow to compute
    /// with) to zero.
    ///
    /// # Real-time checks
    ///
    /// In [`Realtime`](RenderMode::Realtime) mode each thread also works inside a
    /// [`RealtimeScope`], so that a checking allocator or lock can refuse an allocation, a free or
    /// a wait there. In [`Offline`](RenderMode::Offline) mode a node may block and allocate.
    ///
    /// # Examples
    ///
    /// See the [crate's quick start](crate#quick-start) for an example.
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
        let realtime = self.is_realtime();
        let Self {
            receiver,
            running_writer,
            clock,
            threads,
            counters,
            is_new_instance_unrendered,
            published_generation,
            ..
        } = self;
        // The new instance, if one was sent, replaces the old one, which goes back whole. When it
        // no longer has a node with a final call, this block is first the old instance's last one,
        // and the new one renders from the next. It then takes the old one's rate windows and line
        // contents before any of its tasks runs.
        let mut ended = false;
        let instance = if std::mem::take(is_new_instance_unrendered) {
            receiver.get_mut()
        } else {
            receiver.receive(
                |_| {},
                |old, new| {
                    if old.operations.has_final_calls(&new.operations)
                        || !new.releases.sources.is_empty()
                    {
                        let next = Some(&**new);
                        render_instance(
                            threads, counters, clock, old, next, frames, offset, realtime, outputs,
                        );
                        ended = true;
                    }
                    new.adopt(old, clock.frame.get(), &counters.lost_line_events);
                },
            )
        };
        if ended {
            *is_new_instance_unrendered = true;
            return;
        }
        let Some(instance) = instance else {
            return;
        };
        let generation = instance.generation();
        // Once a plan, before its first block: tell the nodes that asked, publish the plan with
        // the first frame it plays, and only then say that it was taken.
        if generation.get() != *published_generation {
            *published_generation = generation.get();
            instance.operations.call_adopted(generation);
            running_writer.set(generation, Frame::new(clock.frame.get()));
            for notifier in &*instance.commit_notifiers {
                notifier.notify();
            }
        }
        render_instance(
            threads, counters, clock, instance, None, frames, offset, realtime, outputs,
        );
    }
}

/// Renders one block of `instance` over the pool, lends its outputs at `offset` and moves the clock
/// past it. `next` is the instance that replaces it, when this is its last block.
fn render_instance<F: Float>(
    threads: &mut Threads,
    counters: &Counters,
    clock: &mut Clock,
    instance: &Instance<F>,
    next: Option<&Instance<F>>,
    frames: Samples,
    offset: Samples,
    realtime: bool,
    outputs: &mut impl FnMut(Samples, NodeKey, Planes<'_, F>),
) {
    let level = threads.max_level.get();
    let block = BlockContext {
        start: clock.frame,
        frames,
        counters,
        next,
    };
    threads.pool.for_each_with_thread(
        &instance.schedule,
        &mut threads.participants,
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
    if let Some(next) = next {
        next.releases.carry(block.start, frames);
    }
    clock.advance(frames);
    instance.lend_outputs(offset, frames, outputs);
}

impl<F: Float> Control<F> {
    /// Sends `instance` to the renderer, which takes it at its next block.
    ///
    /// # Errors
    ///
    /// Returns `instance` back if the one sent before still waits for the renderer (use
    /// [`replace_pending`](Self::replace_pending)), if the renderer is dropped or being dropped,
    /// or if `instance` was built for a renderer with another largest block. It is also returned
    /// while one the renderer gave back has not been [taken back](Self::take_back); while the
    /// renderer is taking the last one sent, one such may still wait.
    ///
    /// # Examples
    ///
    /// See the [crate's quick start](crate#quick-start) for an example.
    pub fn send(&mut self, instance: Box<Instance<F>>) -> Result<(), Box<Instance<F>>> {
        // This renderer cuts its own blocks, which the instance's values must be as long as.
        if instance.arenas.block != self.config.max_block().samples().get() {
            return Err(instance);
        }
        self.sender.send(instance)
    }

    /// Puts `instance` in the place of a sent one that the renderer has not taken, and returns
    /// that one. The renderer takes one of the two at its next block.
    ///
    /// # Errors
    ///
    /// Returns `instance` back if no sent instance waits (the renderer took it, is taking it, or
    /// is dropped), or if `instance` was built for a renderer with another largest block.
    ///
    /// # Examples
    ///
    /// Instances are built as for [`send`](Self::send); see the
    /// [crate's quick start](crate#quick-start).
    pub fn replace_pending(
        &mut self,
        instance: Box<Instance<F>>,
    ) -> Result<Box<Instance<F>>, Box<Instance<F>>> {
        if instance.arenas.block != self.config.max_block().samples().get() {
            return Err(instance);
        }
        self.sender.replace_pending(instance)
    }

    /// Returns `true` once the renderer is dropped. [`send`](Self::send) is then refused.
    #[must_use]
    pub fn is_renderer_dropped(&self) -> bool {
        self.sender.is_receiver_dropped()
    }

    /// Returns `true` while a sent instance waits to be taken, or is being taken.
    ///
    /// A [`send`](Self::send) can be accepted while this is `true`, once the renderer has begun
    /// to take the last one. A renderer being dropped keeps it `true` until it has given the
    /// instance back.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.sender.is_pending()
    }

    /// Returns an instance that the renderer gave back, or `None` if there is none.
    ///
    /// That is one it replaced or, after it is dropped, each one it still had. Free it with
    /// [`Instance::free`].
    pub fn take_back(&mut self) -> Option<Box<Instance<F>>> {
        self.sender.take_back().map(Returned::into_inner)
    }

    /// Returns the renderer's configuration, which every node of an instance sent to it is prepared
    /// for.
    #[must_use]
    pub const fn config(&self) -> &RenderConfig {
        &self.config
    }

    /// Returns the renderer's metrics.
    #[must_use]
    pub const fn metrics(&self) -> &Metrics {
        &self.metrics
    }
}
