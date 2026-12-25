//! [`Node`] and [`Processor`], the two halves of a node, and what builds them.

use crate::context::PrepareContext;
use crate::declaration::{Declaration, DeclarationError, WrongPortCount};
use crate::io::Io;
use crate::port::EventOutput;
use crate::rate_limiter::EventWriter;
use std::error::Error;
use tutti_buffers::{Float, MaxBlock};
use tutti_units::{Frame, SampleRate, Samples};

/// A node as the control side builds it: one `prepare` makes its [`Declaration`] and the
/// [`Processor`] that runs it.
///
/// `F` is the graph's float, `f32` or `f64`; an `f32` graph and an `f64` graph never mix. A node
/// implements this trait and nothing else of the graph's: its ports are data in the declaration,
/// because a plugin's ports are known only at run time.
pub trait Node<F: Float>: Send {
    /// Builds the node's DSP for the configuration of `cx` ([`PrepareContext::config`]) and returns
    /// its declaration and the processor that runs it.
    ///
    /// It may allocate, lock and fail, and it is never called from the audio thread. A node has one
    /// `prepare` per processor: a new processor is a new `prepare`.
    ///
    /// A processor that reads non-scalar state through an `arc_lend::Reader` is given that reader
    /// here, built with [`PrepareContext::reader`], which names the reader's cell, so that
    /// `Graph::reclaim` of `tutti-graph` frees the cell's old values and the app ticks no collector
    /// for it (R17 of the
    /// [reference](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/requirements/nodes-wires.md#r17)).
    /// A cell stays named although this call then fails or the node is refused. That keeps no cell
    /// alive.
    ///
    /// # Errors
    ///
    /// [`PrepareError`], with the node's own reason in [`Failed`](PrepareError::Failed). A wrong port count reaches it through `?`. The
    /// caller that accepts the declaration runs [`Declaration::check`] and refuses it with
    /// [`PrepareError::Declaration`] before it runs the processor.
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError>;
}

/// A boxed node is a node, so a node chosen at run time is added as any other.
impl<F: Float, N: Node<F> + ?Sized> Node<F> for Box<N> {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        (**self).prepare(cx)
    }
}

/// The audio half of a node: renders one block per call.
pub trait Processor<F: Float>: Send {
    /// Reads `io`'s inputs and events and writes every sample of every audio output, on every call.
    ///
    /// It is never called with no frames. It does not allocate, lock, wait, log, or keep a reference
    /// from `io` past the call.
    ///
    /// The one wait allowed is a node's whose block is made in another process (a plugin in a
    /// server): it may wait for that block until a time limit the app gave the node. Past the limit
    /// it writes silence and counts the block as lost, and it does not wait for that block again.
    fn process(&mut self, io: &mut Io<'_, '_, F>);

    /// The last call of a node that asked for one
    /// ([`Declaration::set_final_call`](crate::Declaration::set_final_call)), made once after the
    /// node was removed, so that it releases what it started: a note-off for each note it has
    /// sounding, on the ports the note-on went out of.
    ///
    /// The renderer makes it in one last block of the plan that still has the node, so every wire
    /// is as it was, although the same commit disconnected or rewired it. The next plan takes over
    /// from the block after. Every other node, one removed without a final call included, gets
    /// [`process`](Self::process) in that block. It is called although the node reported idle,
    /// [`wakes`](Self::wakes) is not asked, and a [report of idle](Io::report_idle) in it is ignored.
    /// A node that panicked before is not called. Dropping the renderer or the graph makes no final
    /// call.
    ///
    /// It keeps the rules of `process`: it writes every sample of every audio output, allocates,
    /// locks and waits on nothing. It reads this block's inputs, and it starts no note.
    ///
    /// **Events are what it guarantees.** It may fade its audio, but the block is from one frame to
    /// the largest block, so no length of fade is certain, and on a wire delayed for latency only
    /// the frames that leave the delay in this block are heard. Fading a node out before it is
    /// removed stays the app's.
    ///
    /// The default writes silence to every audio output and in-place port and gives no event: it
    /// empties the in-place event ports.
    fn end(&mut self, io: &mut Io<'_, '_, F>) {
        io.release_nothing();
    }

    /// Releases what the node sent over an event wire a commit removes, while the node itself
    /// stays: a note-off for each note that wire's receiver has sounding from this node. It is made
    /// only for a node that asked for a
    /// [final call](crate::Declaration::set_final_call), once for each event output a removed wire
    /// leaves, in the last block of the plan that has the wire, after that block's
    /// [`process`](Self::process).
    ///
    /// What it writes into `events` reaches the removed wires and no other: a wire the port keeps
    /// gets none of it, and the node goes on as it was. On a removed wire it arrives after the
    /// block's own events (an offset before the last of them is moved up to it), through the wire's
    /// delay if it has one. `events` takes the releases of `set_final_call` in all, and counts what
    /// it refuses past them. The same port may have a new wire from the next block on.
    ///
    /// A wire out of an in-place event port is not released. The default writes nothing. It keeps
    /// the rules of `process`.
    fn release(&mut self, port: EventOutput, events: &mut EventWriter<'_>) {
        let _ = (port, events);
    }

    /// Whether something the node reads outside its ports is no longer what it last read, so it has
    /// to be called although it reported idle and every input is silent. It returns `false` unless
    /// the node overrides it, which is right for a node that reads nothing outside its ports.
    ///
    /// `output_frame` and `block_frames` are what [`Io::output_frame`] and [`Io::block_frames`]
    /// would give a call of the node in this block: the output frame, with the alignment and the
    /// node's arrival in it, and the block's length. A node that knows the output frame it next has
    /// something to do at reports idle in a call and answers `true` for the block that has that
    /// frame. A committed latency change may move the node's output frame past it while the node
    /// sleeps, so the answer is `true` for every block that does not end at or before the frame
    /// (`frame < output_frame + block_frames`), until the node is called.
    ///
    /// The renderer asks it in a block it would otherwise skip the node in, exactly once for that
    /// node in that block, and in no other block: not of a node whose last call did not
    /// [report idle](Io::report_idle), and not of one with sound at an audio input or an event at an
    /// event input. On `true` the node is called in that same block; on `false` it is skipped.
    ///
    /// A node that reports idle and reads cells of its own (a parameter the app writes) keeps the
    /// value it last read of each, and here compares every cell it aims at against that value. A
    /// cell left out of the comparison is one whose writes a skipped node does not hear.
    ///
    /// For a write that completes between two blocks the answer is exact: the next block asks,
    /// and a node that answers `true` reads the value in the block a node called all along reads it
    /// in. A write that races a running block has no guarantee: that block or the next one sees
    /// it, and a skipped node and a called one may differ. A value written and written back between
    /// two asks is no change.
    ///
    /// It runs on the audio thread, under the node's fuse as [`process`](Self::process) does. It does
    /// not allocate, lock, wait or log, and every loop in it has a bound fixed when the node is
    /// built.
    fn wakes(&mut self, output_frame: Frame, block_frames: Samples) -> bool {
        let _ = (output_frame, block_frames);
        false
    }
}

/// What every node and the renderer read when they are built: the sample rate, the largest block
/// and the render mode.
///
/// One value is given to every node's [`prepare`](Node::prepare) and kept by the graph, so every
/// node and the renderer agree on it. Make one with [`RenderConfig::new`], or take the
/// [`Default`]: 48 kHz, blocks of at most 512 frames, [`RenderMode::Realtime`].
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
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderConfig {
    sample_rate: SampleRate,
    max_block: MaxBlock,
    mode: RenderMode,
}

impl RenderConfig {
    /// The sample rate of the default configuration: 48 kHz.
    pub const DEFAULT_SAMPLE_RATE: SampleRate = SampleRate::HZ_48000;

    /// The largest block of the default configuration: 512 frames.
    pub const DEFAULT_MAX_BLOCK: MaxBlock = match MaxBlock::new(Samples::new(512)) {
        Some(block) => block,
        None => panic!("the default largest block is from 1 to u32::MAX frames"),
    };

    /// A configuration with this sample rate, largest block and render mode.
    #[must_use]
    pub const fn new(sample_rate: SampleRate, max_block: MaxBlock, mode: RenderMode) -> Self {
        Self {
            sample_rate,
            max_block,
            mode,
        }
    }

    /// The graph's sample rate.
    #[must_use]
    pub const fn sample_rate(&self) -> SampleRate {
        self.sample_rate
    }

    /// The largest block, in frames, that [`Processor::process`] is called with.
    #[must_use]
    pub const fn max_block(&self) -> MaxBlock {
        self.max_block
    }

    /// Whether blocks arrive under realtime pressure.
    #[must_use]
    pub const fn mode(&self) -> RenderMode {
        self.mode
    }
}

impl Default for RenderConfig {
    /// 48 kHz, blocks of at most 512 frames, [`RenderMode::Realtime`].
    fn default() -> Self {
        Self::new(
            Self::DEFAULT_SAMPLE_RATE,
            Self::DEFAULT_MAX_BLOCK,
            RenderMode::Realtime,
        )
    }
}

/// Whether blocks arrive under realtime pressure.
///
/// The mode is fixed when a node is prepared. A node that picks an algorithm, a buffer size or a way
/// of waiting by it does so in [`Node::prepare`]; a change of mode is a new `prepare`.
///
/// ```
/// use tutti_graph_node::RenderMode;
///
/// assert_eq!(RenderMode::default(), RenderMode::Realtime);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RenderMode {
    /// Blocks arrive at a realtime cadence: a processor finishes each block in its slice and never
    /// waits. A render prepared this way runs inside a real-time scope, so an allocation or a free
    /// is a bug. The default, because a node told nothing behaves as it does live.
    #[default]
    Realtime,
    /// Blocks arrive without time pressure (a bounce or a freewheeling render). A node may wait for
    /// its inputs, allocate, and spend more per block for higher quality.
    Offline,
}

/// Why a node could not be built.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PrepareError {
    /// The node's declaration was refused.
    #[error(transparent)]
    Declaration(#[from] DeclarationError),
    /// The node asked a port list for a count of indices it does not hold.
    #[error(transparent)]
    PortCount(#[from] WrongPortCount),
    /// The node panicked while it was prepared. The caller that runs `prepare` under a fuse
    /// reports it with this variant.
    #[error("the node panicked while it was prepared")]
    Panicked,
    /// The node's own reason.
    #[error("the node could not be prepared: {0}")]
    Failed(#[source] Box<dyn Error + Send + Sync>),
}

impl PrepareError {
    /// The node's own reason `cause`.
    pub fn failed(cause: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self::Failed(cause.into())
    }
}
