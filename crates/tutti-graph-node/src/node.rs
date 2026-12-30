//! The two halves of a node, [`Node`] and [`Processor`], and what they are built from.

use crate::context::PrepareContext;
use crate::declaration::{Declaration, DeclarationError, WrongPortCount};
use crate::io::Io;
use crate::port::EventOutput;
use crate::rate_limiter::EventWriter;
use crate::work::{BackgroundWork, Readiness};
use std::error::Error;
use tutti_buffers::{Float, MaxBlock};
use tutti_rt_seqlock::Generation;
use tutti_units::{Frame, SampleRate, Samples};

/// A sound generator or effect, as your program creates it before a graph runs it.
///
/// [`prepare`](Self::prepare) turns it into the two things a graph needs: a [`Declaration`] of its
/// ports, and the [`Processor`] that computes its sound. The [crate page](crate) builds several
/// nodes, step by step.
///
/// `F` is the graph's sample type, `f32` or `f64`. One graph uses one of them.
///
/// The ports are data in the declaration, not part of the type. That is because a plugin only
/// learns its ports while the program runs.
pub trait Node<F: Float>: Send {
    /// Builds the node's processor and lists its ports.
    ///
    /// **When and where:** the graph calls it when the node is added (`Graph::add` of
    /// `tutti-graph`), on the thread that adds it. That is never the audio thread, so it may
    /// allocate, lock, read files and fail. Each processor comes from its own call.
    ///
    /// The sample rate, the largest block and the render mode are in [`PrepareContext::config`].
    /// Size every buffer here, so that the processor never has to.
    ///
    /// A panic here is caught by the graph and reported as [`PrepareError::Panicked`].
    ///
    /// # Errors
    ///
    /// Returns a [`PrepareError`]. Put a reason of your own in it with [`PrepareError::failed`]. A
    /// [`WrongPortCount`] converts into it with `?`.
    ///
    /// The graph also checks the returned declaration with [`Declaration::check`], and refuses one
    /// that fails with [`PrepareError::Declaration`].
    ///
    /// # Examples
    ///
    /// This oscillator reads its waveform from a table that the program can replace while it plays.
    /// It asks [`PrepareContext::reader`] for its view of the table:
    ///
    /// ```
    /// use arc_lend::{Publisher, Reader};
    /// use tutti_buffers::ChannelMap;
    /// use tutti_graph_node::{
    ///     AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
    /// };
    ///
    /// /// Plays the table `hertz` times a second.
    /// struct Wavetable {
    ///     table: Publisher<Vec<f32>>,
    ///     hertz: f64,
    /// }
    ///
    /// struct WavetableProcessor {
    ///     out: AudioOutput,
    ///     table: Reader<Vec<f32>>,
    ///     /// Where in the table, from 0 to 1.
    ///     phase: f64,
    ///     step: f64,
    /// }
    ///
    /// impl Node<f32> for Wavetable {
    ///     fn prepare(
    ///         &mut self,
    ///         cx: &mut PrepareContext<'_>,
    ///     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
    ///         let mut declaration = Declaration::new();
    ///         let out = declaration.audio_output(ChannelMap::MONO);
    ///         let step = self.hertz / cx.config().sample_rate().get();
    ///         let table = cx.reader(&self.table);
    ///         let processor = WavetableProcessor { out, table, phase: 0.0, step };
    ///         Ok((declaration, Box::new(processor)))
    ///     }
    /// }
    ///
    /// impl Processor<f32> for WavetableProcessor {
    ///     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
    ///         let table = self.table.lend();
    ///         for sample in io.audio_output(self.out).plane_mut(0) {
    ///             let index = (self.phase * table.len() as f64) as usize;
    ///             *sample = table.get(index).copied().unwrap_or(0.0);
    ///             self.phase = (self.phase + self.step).fract();
    ///         }
    ///     }
    /// }
    /// ```
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError>;

    /// Hands over what must be done for the node away from the audio thread, such as reading its
    /// file. The default is none.
    ///
    /// A graph calls it once, after [`prepare`](Self::prepare), when the node is accepted. A panic
    /// here or in [`readiness`](Self::readiness) refuses the node. A node that is prepared for
    /// [`RenderMode::Offline`] may return none and do the work in
    /// [`Processor::process`], which may then block.
    ///
    /// A node that wraps another passes this on, and [`readiness`](Self::readiness).
    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> {
        None
    }

    /// Returns what says whether the node can start where the song has moved to. The default is
    /// none, for a node that has nothing to wait for. A graph calls it as it calls
    /// [`take_work`](Self::take_work), and a node may have either without the other:
    /// [`Readiness`] says who notifies whom.
    fn readiness(&self) -> Option<Box<dyn Readiness>> {
        None
    }
}

/// A boxed node is a node, so a node chosen at run time is added as any other.
impl<F: Float, N: Node<F> + ?Sized> Node<F> for Box<N> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        (**self).prepare(cx)
    }

    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> {
        (**self).take_work()
    }

    fn readiness(&self) -> Option<Box<dyn Readiness>> {
        (**self).readiness()
    }
}

/// The part of a node that computes its sound, one block per call, on the audio thread.
///
/// [`Node::prepare`] makes it. Only [`process`](Self::process) is required. The other methods are
/// for nodes that rest while there is nothing to do, or that have something to end when removed.
///
/// The *audio thread* here is the thread that renders the graph, or one of the worker threads that
/// help it. None of these methods may allocate, free, lock, wait, log or print. A panic in one is
/// caught, and the node is silent from then on.
///
/// A processor is dropped on an ordinary thread, not the audio thread, so its `Drop` may free
/// memory.
pub trait Processor<F: Float>: Send {
    /// Computes one block: reads the inputs and events, and writes the outputs.
    ///
    /// **When and where:** once per block, on the audio thread, unless the node
    /// [reported idle](Io::report_idle) and is being skipped. A block has at least one frame and at
    /// most [`RenderConfig::max_block`], and its length can differ from call to call.
    ///
    /// # What it must do
    ///
    /// Write every sample of every audio output, on every call, or mark an output silent with
    /// [`Io::silence_audio_output`].
    ///
    /// Do not read an output, or add to it, before you wrote it. When the call starts, a graph has
    /// filled it with silence in a release build and with NaN in a debug build. So a sample you
    /// skip is found while you develop, and is silence, not another node's sound, for your users.
    ///
    /// Give the same sound however the frames are cut into blocks: how long a block is belongs
    /// to the device, not to the sound. So move ramps and count time by frames, not by calls.
    ///
    /// A node that joins a playing graph begins settled, as if it had heard silence until then,
    /// unless it begins something of its own, such as a phase, or says where a running song is.
    ///
    /// A node built for both `f32` and `f64` sounds the same at both, as closely as its author
    /// says.
    ///
    /// The `tutti-graph-contract` crate, in this repository, tests a node against these rules
    /// with one call, `check_node`.
    ///
    /// # What it must not do
    ///
    /// It must not allocate, lock, wait, log or print, or keep a reference from `io` after it
    /// returns. It must not store a NaN or an infinity from its input in its own state, where it
    /// would stay. Every loop needs a bound that was fixed when the node was built.
    ///
    /// One wait is allowed, for a node whose sound is made in another process, such as a plugin in
    /// a server. It may wait for that block up to a time limit the app gave the node. Past the
    /// limit it writes silence, counts the block as lost and does not wait for that block again.
    ///
    /// # Examples
    ///
    /// See the gain on the [crate page](crate#the-smallest-node-a-gain).
    fn process(&mut self, io: &mut Io<'_, '_, F>);

    /// The node's last call, after it was removed, to end what it started.
    ///
    /// A synthesizer's note sender uses it to send a note-off for every note still sounding.
    ///
    /// **When and where:** once, on the audio thread, only for a node that called
    /// [`Declaration::set_final_call`]. It takes the place of [`process`](Self::process) in that
    /// block. A node that panicked earlier is not called. Dropping the graph or its renderer makes
    /// no such call.
    ///
    /// The wires are still connected as they were, even if the same edit changed them. The call
    /// happens although the node reported idle, [`wakes`](Self::wakes) is not asked, and
    /// [`Io::report_idle`] is ignored.
    ///
    /// It follows the rules of `process`, including writing every output. It starts no new note.
    ///
    /// Only events are certain to arrive. The block may be a single frame, so a fade-out may not
    /// fit. On a wire delayed for latency, only the frames that leave the delay in this block are
    /// heard. Fade a node out before removing it.
    ///
    /// The default writes silence to every audio output and in-place port. It sends no event and
    /// empties the in-place event ports.
    ///
    /// # Examples
    ///
    /// A node that has a note sounding ends it here:
    ///
    /// ```
    /// use tutti_graph_node::{Declaration, EventOutput, FixedRate, Io, Processor};
    /// use tutti_ump::Ump;
    /// use tutti_units::Samples;
    ///
    /// struct Notes {
    ///     out: EventOutput,
    ///     sounding: bool,
    /// }
    ///
    /// impl Processor<f32> for Notes {
    ///     fn process(&mut self, _: &mut Io<'_, '_, f32>) {}
    ///
    ///     fn end(&mut self, io: &mut Io<'_, '_, f32>) {
    ///         if self.sounding {
    ///             let note_off = Ump::masked([0x2080_3C00, 0, 0, 0]);
    ///             // There is room: `set_final_call` asked for one event.
    ///             let _ = io.event_output(self.out).push_at(Samples::ZERO, note_off);
    ///             self.sounding = false;
    ///         }
    ///     }
    /// }
    /// #
    /// # use tutti_graph_node::testing::NodeRig;
    /// # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
    /// # use tutti_units::Frame;
    /// # let mut declaration = Declaration::new();
    /// # let out = declaration.event_output(FixedRate::new(1).unwrap());
    /// # declaration.set_final_call(FixedRate::new(1).unwrap());
    /// # let processor = Box::new(Notes { out, sounding: true });
    /// # let mut rig = NodeRig::new(declaration, processor, RenderConfig::default())?;
    /// # rig.end(Samples::new(8), OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO))?;
    /// # assert_eq!(rig.event_output(out).len(), 1);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        io.release_nothing();
    }

    /// Ends what the node sent down one cable that is being removed, while the node stays.
    ///
    /// For example, the receiver at the other end has a note sounding and needs its note-off.
    ///
    /// **When and where:** on the audio thread, after [`process`](Self::process), in the last block
    /// in which the wire exists. It is called once for each event output that lost a wire, and only
    /// for a node that called [`Declaration::set_final_call`].
    ///
    /// What it writes to `events` reaches only the removed wires. Other wires of the port get none
    /// of it, and the node goes on as before. It arrives after the block's own events, moved later
    /// if its offset is before the last of them, and through the wire's delay if it has one.
    ///
    /// `events` has room for as many events as `set_final_call` asked for, and counts what it
    /// refuses past that. The same port may have a new wire from the next block on.
    ///
    /// A wire out of an in-place event port is not released. The default writes nothing. The rules
    /// of `process` apply.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::{EventOutput, EventWriter, Io, Processor};
    /// use tutti_ump::Ump;
    /// use tutti_units::Samples;
    ///
    /// struct Notes {
    ///     sounding: bool,
    /// }
    ///
    /// impl Processor<f32> for Notes {
    ///     fn process(&mut self, _: &mut Io<'_, '_, f32>) {}
    ///
    ///     fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
    ///         // The node keeps playing: only the removed wire is told to stop.
    ///         if self.sounding {
    ///             let note_off = Ump::masked([0x2080_3C00, 0, 0, 0]);
    ///             let _ = events.push_at(Samples::ZERO, note_off);
    ///         }
    ///     }
    /// }
    /// ```
    fn release(&mut self, port: EventOutput, events: &mut EventWriter<'_>) {
        let _ = (port, events);
    }

    /// Returns whether a resting node has to be called again although nothing arrived at its ports.
    ///
    /// A node needs this if it [reports idle](Io::report_idle) and also watches something outside
    /// its ports, such as a parameter the program writes. Keep the value last read, and compare it
    /// here. A value left out of the comparison is one whose changes a skipped node does not
    /// notice.
    ///
    /// **When and where:** on the audio thread, only in a block where the node would otherwise be
    /// skipped, and then once. A node is skipped if its last call reported idle, every audio input
    /// is silent and no event arrives. On `true` it is called in that same block.
    ///
    /// `output_frame` and `block_frames` are what [`Io::output_frame`] and [`Io::block_frames`]
    /// would return in that call. A node waiting for a certain frame, such as the start of a clip,
    /// answers `true` when `frame < output_frame + block_frames`. A change of latency can move the
    /// output frame past `frame` while the node sleeps, and this test still catches it.
    ///
    /// A change written between two blocks is seen by the next one. A change written while a block
    /// runs may be seen by that block or the next, so a skipped node and a called one may differ
    /// then. A value changed and changed back between two calls is no change.
    ///
    /// It follows the rules of `process`, with every loop bounded. The default returns `false`,
    /// which is right for a node that reads nothing outside its ports.
    ///
    /// # Examples
    ///
    /// This node sends a constant value, and wakes when the program changes it:
    ///
    /// ```
    /// use std::sync::Arc;
    /// use std::sync::atomic::{AtomicU32, Ordering};
    /// use tutti_graph_node::{AudioOutput, Io, Processor};
    /// use tutti_units::{Frame, Samples};
    ///
    /// struct Constant {
    ///     out: AudioOutput,
    ///     value: Arc<AtomicU32>,
    ///     last: f32,
    /// }
    ///
    /// impl Constant {
    ///     fn read(&self) -> f32 {
    ///         f32::from_bits(self.value.load(Ordering::Relaxed))
    ///     }
    /// }
    ///
    /// impl Processor<f32> for Constant {
    ///     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
    ///         self.last = self.read();
    ///         io.audio_output(self.out).plane_mut(0).fill(self.last);
    ///         // While skipped, the output reads as this value on every frame.
    ///         io.rest_audio(self.out, 0, self.last);
    ///         io.report_idle();
    ///     }
    ///
    ///     fn wakes(&mut self, _: Frame, _: Samples) -> bool {
    ///         self.read() != self.last
    ///     }
    /// }
    /// ```
    fn wakes(&mut self, output_frame: Frame, block_frames: Samples) -> bool {
        let _ = (output_frame, block_frames);
        false
    }

    /// The renderer took a new plan that has this node.
    ///
    /// Only a node that called [`Declaration::set_adoption_call`] gets it: once for each plan,
    /// before any node of the plan runs, on the audio thread. It follows the rules of
    /// [`process`](Self::process). `generation` is the ticket of the commit.
    ///
    /// Two nodes that share one thing, such as the old and the new node of a plugin while both are
    /// in a plan, can tell from it which of them a plan still has.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::{Io, Processor};
    /// use tutti_rt_seqlock::Generation;
    ///
    /// struct LatestGeneration(Option<Generation>);
    ///
    /// impl Processor<f32> for LatestGeneration {
    ///     fn process(&mut self, _: &mut Io<'_, '_, f32>) {}
    ///
    ///     fn adopted(&mut self, generation: Generation) {
    ///         self.0 = Some(generation);
    ///     }
    /// }
    /// ```
    fn adopted(&mut self, generation: Generation) {
        let _ = generation;
    }
}

/// The most blocks of the largest size by which the first block of a commit follows the frames
/// rendered when the commit returns.
///
/// The graph promises it of `commit`, which says when fewer blocks are enough. Count with it where
/// something outside the graph has to be in step with a new graph, such as a change of latency.
///
/// # Examples
///
/// ```
/// use tutti_graph_node::MAX_BLOCKS_BEFORE_COMMIT_STARTS;
/// use tutti_graph_node::tutti_units::Samples;
///
/// // `rendered` is what the renderer's metrics say when `commit` has returned.
/// let (rendered, largest_block) = (Samples::new(4_800), Samples::new(512));
/// let started_by = rendered.get() + MAX_BLOCKS_BEFORE_COMMIT_STARTS * largest_block.get();
/// assert_eq!(started_by, 6_336);
/// ```
pub const MAX_BLOCKS_BEFORE_COMMIT_STARTS: usize = 3;

/// The sample rate, the largest block and the render mode a graph runs with.
///
/// Every node's [`prepare`](Node::prepare) is given the same one, so all of them agree. Read it
/// to size buffers and to turn seconds into frames.
///
/// Make one with [`RenderConfig::new`], or take the [`Default`]: 48 kHz, blocks of at most 512
/// frames, [`RenderMode::Realtime`].
///
/// # Examples
///
/// ```
/// use tutti_buffers::MaxBlock;
/// use tutti_graph_node::{RenderConfig, RenderMode};
/// use tutti_units::{SampleRate, Samples};
///
/// let max_block = MaxBlock::new(Samples::new(256)).unwrap();
/// let config = RenderConfig::new(SampleRate::HZ_44100, max_block, RenderMode::Offline);
/// assert_eq!(config.sample_rate(), SampleRate::HZ_44100);
/// assert_eq!(config.max_block().get(), 256);
/// assert_eq!(config.mode(), RenderMode::Offline);
///
/// assert_eq!(RenderConfig::default().max_block().get(), 512);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderConfig {
    sample_rate: SampleRate,
    max_block: MaxBlock,
    mode: RenderMode,
}

impl RenderConfig {
    /// The default sample rate: 48 kHz.
    pub const DEFAULT_SAMPLE_RATE: SampleRate = SampleRate::HZ_48000;

    /// The default largest block: 512 frames.
    pub const DEFAULT_MAX_BLOCK: MaxBlock = match MaxBlock::new(Samples::new(512)) {
        Some(block) => block,
        None => panic!("the default largest block is from 1 to u32::MAX frames"),
    };

    /// Creates a configuration. See [`RenderConfig`] for an example.
    #[must_use]
    pub const fn new(sample_rate: SampleRate, max_block: MaxBlock, mode: RenderMode) -> Self {
        Self {
            sample_rate,
            max_block,
            mode,
        }
    }

    /// Returns the sample rate, in frames per second.
    #[must_use]
    pub const fn sample_rate(&self) -> SampleRate {
        self.sample_rate
    }

    /// Returns the largest block [`Processor::process`] is called with, in frames.
    #[must_use]
    pub const fn max_block(&self) -> MaxBlock {
        self.max_block
    }

    /// Returns whether blocks have a deadline.
    #[must_use]
    pub const fn mode(&self) -> RenderMode {
        self.mode
    }
}

impl Default for RenderConfig {
    /// Returns 48 kHz, blocks of at most 512 frames, [`RenderMode::Realtime`].
    fn default() -> Self {
        Self::new(
            Self::DEFAULT_SAMPLE_RATE,
            Self::DEFAULT_MAX_BLOCK,
            RenderMode::Realtime,
        )
    }
}

/// Whether the graph is playing live or rendering to a file.
///
/// The mode is fixed when a node is prepared. A node that picks an algorithm or a buffer size by
/// it does so in [`Node::prepare`]. A new mode means a new call to `prepare`.
///
/// ```
/// use tutti_graph_node::RenderMode;
///
/// assert_eq!(RenderMode::default(), RenderMode::Realtime);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RenderMode {
    /// Blocks arrive at the speed of playback, and each has a deadline.
    ///
    /// A processor never waits, and an allocation or a free on the audio thread is a bug. This is
    /// the default, so that a node told nothing behaves as it does live.
    #[default]
    Realtime,
    /// Blocks have no deadline, as when rendering to a file faster or slower than playback.
    ///
    /// A node may wait for its inputs, allocate, and spend more time on higher quality.
    Offline,
}

/// Why a node could not be built.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PrepareError {
    /// The node's list of ports was refused. See [`Declaration::check`].
    #[error(transparent)]
    Declaration(#[from] DeclarationError),
    /// The node asked for a number of port indices that it does not have.
    #[error(transparent)]
    PortCount(#[from] WrongPortCount),
    /// The node panicked in [`Node::prepare`].
    #[error("the node panicked while it was prepared")]
    Panicked,
    /// The node's own reason.
    #[error("the node could not be prepared: {0}")]
    Failed(#[source] Box<dyn Error + Send + Sync>),
}

impl PrepareError {
    /// Creates a [`PrepareError::Failed`] from the node's own error or message.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::PrepareError;
    ///
    /// let error = PrepareError::failed("the impulse response is empty");
    /// assert_eq!(error.to_string(), "the node could not be prepared: the impulse response is empty");
    /// ```
    pub fn failed(cause: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self::Failed(cause.into())
    }
}
