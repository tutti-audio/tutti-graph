//! [`Node`] and [`Processor`], the two halves of a node, and what builds them.

use crate::declaration::{Declaration, DeclarationError, PortCountError};
use crate::io::Io;
use std::error::Error;
use tutti_buffers::{Float, MaxBlock};
use tutti_units::{SampleRate, Samples};

/// A node as the control side builds it: one `prepare` makes its [`Declaration`] and the
/// [`Processor`] that runs it.
///
/// `F` is the graph's float, `f32` or `f64`; an `f32` graph and an `f64` graph never mix. A node
/// implements this trait and nothing else of the graph's: its ports are data in the declaration,
/// because a plugin's ports are known only at run time.
pub trait Node<F: Float>: Send {
    /// Builds the node's DSP for `config` and returns its declaration and the processor that runs it.
    ///
    /// It may allocate, lock and fail, and it is never called from the audio thread. A node has one
    /// `prepare` per processor: a new processor is a new `prepare`.
    ///
    /// # Errors
    ///
    /// [`PrepareError`], with the node's own reason in [`Failed`](PrepareError::Failed). A port past
    /// [`MAX_PORTS_PER_KIND`](crate::MAX_PORTS_PER_KIND) and a wrong port count reach it through `?`.
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError>;
}

/// A boxed node is a node, so a node chosen at run time is added as any other.
impl<F: Float, N: Node<F> + ?Sized> Node<F> for Box<N> {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        (**self).prepare(config)
    }
}

/// The audio half of a node: renders one block per call.
pub trait Processor<F: Float>: Send {
    /// Reads `io`'s inputs and events and writes every sample of every audio output, on every call.
    ///
    /// It is never called with no frames. It does not allocate, lock, wait, log, or keep a reference
    /// from `io` past the call.
    fn process(&mut self, io: &mut Io<'_, '_, F>);
}

/// What every node and the renderer read when they are built: the sample rate, the largest block
/// and the render mode.
///
/// One value is given to every node's [`prepare`](Node::prepare) and kept by the graph, so every
/// node and the renderer agree on it. Make one with [`RenderConfig::builder`], or take the
/// [`Default`]: 48 kHz, blocks of at most 512 frames, [`RenderMode::Realtime`].
///
/// # Examples
///
/// ```
/// use tutti_graph_node::{RenderConfig, RenderMode};
/// use tutti_units::SampleRate;
///
/// let config = RenderConfig::builder()
///     .sample_rate(SampleRate::HZ_44100)
///     .max_block(256)
///     .mode(RenderMode::Offline)
///     .build()?;
/// assert_eq!(config.sample_rate(), SampleRate::HZ_44100);
/// assert_eq!(config.max_block().get(), 256);
/// assert_eq!(config.mode(), RenderMode::Offline);
/// # Ok::<(), tutti_graph_node::RenderConfigError>(())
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

    /// The largest block of the default configuration, in frames: 512.
    pub const DEFAULT_MAX_BLOCK: usize = 512;

    /// A builder that starts from the [`Default`] configuration.
    pub fn builder() -> RenderConfigBuilder {
        RenderConfigBuilder::new()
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
        Self {
            sample_rate: Self::DEFAULT_SAMPLE_RATE,
            max_block: DEFAULT_MAX_BLOCK,
            mode: RenderMode::Realtime,
        }
    }
}

/// Builds a [`RenderConfig`], starting from the [`Default`] one.
///
/// # Examples
///
/// ```
/// use tutti_graph_node::{RenderConfig, RenderConfigError};
///
/// let config = RenderConfig::builder().max_block(64).build()?;
/// assert_eq!(config.max_block().get(), 64);
///
/// assert_eq!(
///     RenderConfig::builder().max_block(0).build(),
///     Err(RenderConfigError::MaxBlock(0)),
/// );
/// # Ok::<(), RenderConfigError>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
#[must_use]
pub struct RenderConfigBuilder {
    sample_rate: SampleRate,
    max_block: usize,
    mode: RenderMode,
}

impl Default for RenderConfigBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl RenderConfigBuilder {
    /// A builder at the [`Default`] configuration.
    pub const fn new() -> Self {
        Self {
            sample_rate: RenderConfig::DEFAULT_SAMPLE_RATE,
            max_block: RenderConfig::DEFAULT_MAX_BLOCK,
            mode: RenderMode::Realtime,
        }
    }

    /// The sample rate. The default is [`RenderConfig::DEFAULT_SAMPLE_RATE`].
    pub const fn sample_rate(mut self, sample_rate: SampleRate) -> Self {
        self.sample_rate = sample_rate;
        self
    }

    /// The largest block, in frames, that the graph renders at once; a longer render is cut into
    /// blocks of at most this many. It must be from 1 to `u32::MAX`. The default is
    /// [`RenderConfig::DEFAULT_MAX_BLOCK`].
    pub const fn max_block(mut self, frames: usize) -> Self {
        self.max_block = frames;
        self
    }

    /// The render mode. The default is [`RenderMode::Realtime`].
    pub const fn mode(mut self, mode: RenderMode) -> Self {
        self.mode = mode;
        self
    }

    /// The configuration.
    ///
    /// # Errors
    ///
    /// [`RenderConfigError::MaxBlock`] when the largest block is 0 or past `u32::MAX` frames.
    pub fn build(self) -> Result<RenderConfig, RenderConfigError> {
        let max_block = MaxBlock::new(Samples::new(self.max_block))
            .ok_or(RenderConfigError::MaxBlock(self.max_block))?;
        Ok(RenderConfig {
            sample_rate: self.sample_rate,
            max_block,
            mode: self.mode,
        })
    }
}

/// [`RenderConfig::DEFAULT_MAX_BLOCK`] as a block; the match is evaluated when the crate compiles.
const DEFAULT_MAX_BLOCK: MaxBlock =
    match MaxBlock::new(Samples::new(RenderConfig::DEFAULT_MAX_BLOCK)) {
        Some(block) => block,
        None => panic!("the default largest block is from 1 to u32::MAX frames"),
    };

/// A [`RenderConfig`] that cannot be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RenderConfigError {
    /// The largest block, in frames, is 0 or past `u32::MAX`.
    #[error("a block holds from 1 to u32::MAX frames, not {0}")]
    MaxBlock(usize),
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
    PortCount(#[from] PortCountError),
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
