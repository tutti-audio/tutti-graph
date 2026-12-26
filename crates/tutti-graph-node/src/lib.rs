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
//! `prepare` builds the node's DSP for the [`RenderConfig`] of its [`PrepareContext`] and returns, together, its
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
//!     Declaration, Io, Node, PrepareContext, PrepareError, Processor,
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
//!         _: &mut PrepareContext<'_>,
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
//! A processor reads non-scalar state, such as a table, through an `arc_lend::Reader`, which
//! `prepare` builds with [`PrepareContext::reader`]. That names the reader's cell, so the graph
//! frees the cell's old values:
//!
//! ```
//! use arc_lend::{Publisher, Reader};
//! use tutti_buffers::ChannelMap;
//! use tutti_graph_node::{
//!     AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
//! };
//!
//! /// A wavetable oscillator at `hertz`, over a table the app publishes.
//! struct Wavetable {
//!     table: Publisher<Vec<f32>>,
//!     hertz: f64,
//! }
//!
//! struct WavetableProcessor {
//!     out: AudioOutput,
//!     table: Reader<Vec<f32>>,
//!     /// Cycles, from 0 to 1.
//!     phase: f64,
//!     step: f64,
//! }
//!
//! impl Node<f32> for Wavetable {
//!     fn prepare(
//!         &mut self,
//!         cx: &mut PrepareContext<'_>,
//!     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//!         let mut declaration = Declaration::new();
//!         let out = declaration.audio_output(ChannelMap::MONO);
//!         let step = self.hertz / cx.config().sample_rate().get();
//!         let table = cx.reader(&self.table);
//!         let processor = WavetableProcessor { out, table, phase: 0.0, step };
//!         Ok((declaration, Box::new(processor)))
//!     }
//! }
//!
//! impl Processor<f32> for WavetableProcessor {
//!     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//!         let table = self.table.lend();
//!         for sample in io.audio_output(self.out).plane_mut(0) {
//!             let index = (self.phase * table.len() as f64) as usize;
//!             *sample = table.get(index).copied().unwrap_or(0.0);
//!             self.phase = (self.phase + self.step).fract();
//!         }
//!     }
//! }
//! ```
//!
//! # A node that rests
//!
//! A node with nothing to do reports idle with [`Io::report_idle`] and is not called again while its
//! inputs stay silent, no event arrives and [`Processor::wakes`] answers `false`. A node whose
//! outputs are then not zero, as a constant source or a gate that stays high, names each value with
//! [`Io::rest_audio`] in the same call, and its outputs read as those values in every block it is
//! skipped for, bit for bit what it would have written.
//!
//! # When a node is removed
//!
//! A node that has started something others act on, as a note-on whose note-off it still has to
//! send, asks for a final call with [`Declaration::set_final_call`] and releases it in
//! [`Processor::end`]. The renderer calls `end` once, after the node was removed, in one last block
//! over the wires as they were; the argument of `set_final_call` is the room `end` has on each event
//! port on top of the port's rate. Events arrive; audio is best effort, since the block may be as
//! short as one frame. Dropping the renderer or the graph makes no final call.
//!
//! The same node is asked when an event wire out of it is removed and it stays: [`Processor::release`]
//! writes, after that block's `process`, what the removed wire's receiver needs, as a note-off for
//! each of the node's notes it has sounding, and only that wire gets it.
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

mod context;
mod declaration;
mod io;
mod node;
mod port;
mod rate;
mod rate_limiter;

#[cfg(feature = "testing")]
#[cfg_attr(docsrs, doc(cfg(feature = "testing")))]
pub mod testing;

pub use context::PrepareContext;
pub use declaration::{
    Declaration, DeclarationError, MAX_PORTS_PER_KIND, PortKind, PortLabel, Ports, TooManyPorts,
    WrongPortCount,
};
pub use io::{
    Alignment, Arrival, AudioInputs, AudioOutputs, Io, IoError, OutputFrame, PortViews,
    RestSlotsError,
};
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
