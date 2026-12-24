#![doc = include_str!("../README.md")]
//!
//! # Terms
//!
//! - A *node* is a [`Node`] on the control side and the [`Processor`] its [`prepare`](Node::prepare)
//!   returns on the audio side.
//! - A *port* is an attachment point of a node: an input, an output or an *in-place* port, of audio
//!   or of events. An in-place port is one buffer that is both the node's input and its output. Its
//!   position in the node's [`Declaration`] is its *port index* ([`AudioInput`], [`AudioOutput`],
//!   [`AudioInPlace`], [`EventInput`], [`EventOutput`], [`EventInPlace`]).
//! - A wire starts at a *source* ([`AudioSource`], [`EventSource`]: an output or an in-place port)
//!   and ends at a *sink* ([`AudioSink`], [`EventSink`]: an input or an in-place port).
//! - The *rate* of a stream of events is the most events it holds in any window of
//!   [`RenderConfig::max_block`] frames ([`Rate`]). A node states the rate of each event output,
//!   its own or relative to its inputs ([`OutputRate`]); the graph computes the rest from the wiring.
//! - A *block* is the frames a processor renders in one call, from one to
//!   [`RenderConfig::max_block`].
//! - The *output frame* of a call is the frame of the graph's outputs at which the block's first
//!   input frame comes out ([`Io::output_frame`]).
//!
//! # Writing a node
//!
//! `prepare` builds the node's DSP for a [`RenderConfig`] and returns, together, its
//! [`Declaration`] and its [`Processor`]. The declaration is the only copy of the node's shape: the
//! graph reads the channel map of each audio port, the count of event inputs, the rate of each event
//! output, the events each in-place event port may add and the latency from it, and from nothing
//! else. A [`Declaration`] is a plain value: each call that adds a port returns the port's index, and
//! the graph checks the declaration when it accepts the node, refusing one with more ports of a kind
//! than [`MAX_PORTS_PER_KIND`] (or a rate that names a port the node lacks) with
//! [`PrepareError::Declaration`], so an index reaches a processor only through a declaration that
//! passed the check.
//!
//! ```
//! use tutti_buffers::{ChannelMap, Float};
//! use tutti_units::Real;
//! use tutti_graph_node::{
//!     Declaration, Io, Node, PrepareError, Processor, RenderConfig,
//! };
//!
//! struct Gain(f64);
//!
//! struct GainProcessor<F> {
//!     gain: F,
//! }
//!
//! impl<F: Float> Node<F> for Gain {
//!     fn prepare(
//!         &mut self,
//!         _config: &RenderConfig,
//!     ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
//!         let mut declaration = Declaration::new();
//!         declaration.audio_input(ChannelMap::STEREO);
//!         declaration.audio_output(ChannelMap::STEREO);
//!         Ok((declaration, Box::new(GainProcessor { gain: F::from_design(self.0) })))
//!     }
//! }
//!
//! impl<F: Float> Processor<F> for GainProcessor<F> {
//!     fn process(&mut self, io: &mut Io<'_, '_, F>) {
//!         // A node with run-time ports need not store its indices: it iterates.
//!         let (inputs, mut outputs) = io.audio();
//!         for ((_, input), (_, mut output)) in inputs.iter().zip(outputs.iter_mut()) {
//!             for (src, dst) in input.iter().zip(output.iter_mut()) {
//!                 for (x, y) in src.iter().zip(dst.iter_mut()) {
//!                     *y = *x * self.gain;
//!                 }
//!             }
//!         }
//!     }
//! }
//! ```
//!
//! A node whose processor reads non-scalar state through an `arc_lend::Reader` names the reader's
//! cell in [`Node::collect`], so the graph frees the cell's old values ([`Cells`]).
//!
//! # What a processor never does
//!
//! `process` never allocates, locks, waits, calls `tracing`, `log` or a print macro, or keeps a
//! reference from its [`Io`] past the call. It writes every sample of every audio output on every
//! call, because the contents of an output on entry are unspecified, any bits including NaN. It never
//! latches a NaN or an infinity from its input.
//!
//! The renderer, not this crate, runs `process` under a panic fuse: a node that panics is silent
//! from then on. A node needs no type for it; the fuse is `tutti_rt_panic::Fuse` and wraps the call.
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod cells;
mod declaration;
mod io;
mod node;
mod port;
mod rate;
mod rate_limiter;

#[cfg(feature = "testing")]
#[cfg_attr(docsrs, doc(cfg(feature = "testing")))]
pub mod testing;

pub use cells::Cells;
pub use declaration::{
    Declaration, DeclarationError, MAX_PORTS_PER_KIND, PortKind, Ports, TooManyPorts,
    WrongPortCount,
};
pub use io::{Alignment, Arrival, AudioInputs, AudioOutputs, Io, IoError, OutputFrame, PortViews};
pub use node::{Node, PrepareError, Processor, RenderConfig, RenderMode};
pub use port::{
    AudioInPlace, AudioInput, AudioOutput, AudioSink, AudioSource, EventInPlace, EventInput,
    EventOutput, EventSink, EventSource, PortIndex,
};
pub use rate::{FixedRate, OutputRate, Rate, RelativeRate};
pub use rate_limiter::{EventPortState, EventWriter, RateLimiter, RingTooLarge};

// A declaration and a configuration cross to the thread that prepares a node, and a port's state
// lives on the audio thread.
const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<Declaration>();
    send_sync::<RenderConfig>();
    send_sync::<EventPortState>();
    send_sync::<PrepareError>();
    send_sync::<IoError>();
    send_sync::<DeclarationError>();
    send_sync::<RingTooLarge>();
};
