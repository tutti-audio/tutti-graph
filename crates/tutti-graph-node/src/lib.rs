#![doc = include_str!("../README.md")]
//!
//! # Terms
//!
//! - A *node* is a [`Node`] on the control side and the [`Processor`] its [`prepare`](Node::prepare)
//!   returns on the audio side.
//! - A *port* is an attachment point of a node: an audio input, an audio output, an event input or an
//!   event output. Its position in the node's [`Declaration`] is its *port index*
//!   ([`AudioInput`], [`AudioOutput`], [`EventInput`], [`EventOutput`]).
//! - A *block* is the frames a processor renders in one call, from one to
//!   [`RenderConfig::max_block`].
//! - The *output frame* of a call is the frame of the graph's outputs at which the block's first
//!   input frame comes out ([`Io::frame`]).
//!
//! # Writing a node
//!
//! `prepare` builds the node's DSP for a [`RenderConfig`] and returns, together, its
//! [`Declaration`] and its [`Processor`]. The declaration is the only copy of the node's shape: the
//! graph reads the channel map of each audio port, the count of event inputs, the capacity of each
//! event output and the latency from it, and from nothing else. The port indices come only from the
//! finished declaration.
//!
//! ```
//! use tutti_buffers::{ChannelMap, Float};
//! use tutti_units::Real;
//! use tutti_graph_node::{
//!     Declaration, Io, Node, PrepareError, Processor, RenderConfig,
//! };
//! use tutti_units::Latency;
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
//!         let declaration = Declaration::new(Latency::ZERO)
//!             .audio_input(ChannelMap::STEREO)
//!             .audio_output(ChannelMap::STEREO)
//!             .build()?;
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

mod declaration;
mod io;
mod node;
mod port;

#[cfg(feature = "testing")]
#[cfg_attr(docsrs, doc(cfg(feature = "testing")))]
pub mod testing;

pub use declaration::{
    Declaration, DeclarationBuilder, EventCapacity, MAX_PORTS, PortCountError, PortKind, Ports,
    PortsIter, TooManyPorts,
};
pub use io::{
    Alignment, Arrival, EmptyBlock, Inputs, InputsIter, Io, OutputFrame, Outputs, OutputsIter,
    Views,
};
pub use node::{Node, PrepareError, Processor, RenderConfig, RenderMode};
pub use port::{AudioInput, AudioOutput, EventInput, EventOutput, PortIndex};
