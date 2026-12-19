//! [`Node`] and [`Processor`], the two halves of a node, and what builds them.

use crate::declaration::{Declaration, DeclarationError, PortCountError};
use crate::io::Io;
use std::error::Error;
use tutti_buffers::{Float, MaxBlock};
use tutti_units::SampleRate;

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

/// The audio half of a node: renders one block per call.
pub trait Processor<F: Float>: Send {
    /// Reads `io`'s inputs and events and writes every sample of every audio output, on every call.
    ///
    /// It is never called with no frames. It does not allocate, lock, wait, log, or keep a reference
    /// from `io` past the call.
    fn process(&mut self, io: &mut Io<'_, '_, F>);
}

/// What every node and the renderer read when they are built.
///
/// One value is given to every node's [`prepare`](Node::prepare) and kept by the graph, so every node
/// and the renderer agree on it.
///
/// The struct is `#[non_exhaustive]`: a later fact of the render adds a field without breaking a
/// caller, so a value is made with [`new`](Self::new) and [`mode`](Self::mode), and read through
/// its public fields.
///
/// ```
/// use tutti_buffers::MaxBlock;
/// use tutti_graph_node::{RenderConfig, RenderMode};
/// use tutti_units::{SampleRate, Samples};
///
/// let config = RenderConfig::new(SampleRate::HZ_48000, MaxBlock::new(Samples::new(256)).unwrap())
///     .mode(RenderMode::Offline);
/// assert_eq!(config.mode, RenderMode::Offline);
/// assert_eq!(config.max_block, MaxBlock::new(Samples::new(256)).unwrap());
/// ```
///
/// A literal does not compile outside this crate:
///
/// ```compile_fail
/// use tutti_buffers::MaxBlock;
/// use tutti_graph_node::{RenderConfig, RenderMode};
/// use tutti_units::{SampleRate, Samples};
///
/// let _ = RenderConfig {
///     rate: SampleRate::HZ_48000,
///     max_block: MaxBlock::new(Samples::new(256)).unwrap(),
///     mode: RenderMode::Offline,
/// };
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct RenderConfig {
    /// The graph's sample rate.
    pub sample_rate: SampleRate,
    /// The largest block, in frames, that [`Processor::process`] is called with.
    pub max_block: MaxBlock,
    /// Whether blocks arrive under realtime pressure.
    pub mode: RenderMode,
}

impl RenderConfig {
    /// A configuration for `rate` and blocks of at most `max_block` frames, in the default
    /// [`RenderMode::Realtime`].
    #[must_use]
    pub const fn new(rate: SampleRate, max_block: MaxBlock) -> Self {
        Self {
            sample_rate: rate,
            max_block,
            mode: RenderMode::Realtime,
        }
    }

    /// This configuration in `mode`.
    #[must_use]
    pub const fn mode(mut self, mode: RenderMode) -> Self {
        self.mode = mode;
        self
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
