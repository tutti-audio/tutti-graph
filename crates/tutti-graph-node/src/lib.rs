//! Write your own sound generator or effect for a tutti audio graph.
//!
//! An *audio graph* is boxes (*nodes*) joined by cables. It is computed a block of samples at a
//! time, on a thread that must never wait. This crate is what a node implements.
//!
//! Most programs depend on [`tutti-graph`], which builds and runs graphs and re-exports these
//! types. Depend on this crate alone to publish nodes without the graph itself.
//!
//! [`tutti-graph`]: https://github.com/tutti-audio/tutti-graph/tree/main/crates/tutti-graph
//!
//! # A node in two halves
//!
//! A [`Node`] is what your program creates and adds to a graph. Its [`prepare`](Node::prepare)
//! method returns two things:
//!
//! - a [`Declaration`], the list of the node's ports (where cables plug in);
//! - a [`Processor`], which computes the sound, one block per call.
//!
//! The split is about threads. `prepare` runs where allocating memory is fine. The processor runs
//! on the audio thread, where it is not.
//!
//! # The smallest node: a gain
//!
//! This node multiplies its stereo input by a fixed number. `F` is the sample type, `f32` or
//! `f64`:
//!
//! ```
//! use tutti_graph_node::tutti_buffers::{ChannelMap, Float};
//! use tutti_graph_node::{Declaration, Io, Node, PrepareContext, PrepareError, Processor};
//! use tutti_graph_node::tutti_units::Real;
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
//!         let gain = F::from_design(self.0);
//!         Ok((declaration, Box::new(GainProcessor { gain })))
//!     }
//! }
//!
//! impl<F: Float> Processor<F> for GainProcessor<F> {
//!     fn process(&mut self, io: &mut Io<'_, '_, F>) {
//!         let (inputs, mut outputs) = io.audio();
//!         // Each port, then each channel (a "plane") of it, then each sample.
//!         for ((_, input), (_, mut output)) in inputs.iter().zip(outputs.iter_mut()) {
//!             for (from, to) in input.iter().zip(output.iter_mut()) {
//!                 for (x, y) in from.iter().zip(to.iter_mut()) {
//!                     *y = *x * self.gain;
//!                 }
//!             }
//!         }
//!     }
//! }
//! #
//! # use tutti_graph_node::testing::NodeRig;
//! # use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
//! # use tutti_graph_node::tutti_units::{Frame, Samples};
//! # let mut rig = NodeRig::<f32>::prepare(&mut Gain(0.5), RenderConfig::default())?;
//! # let [input] = rig.declaration().audio_inputs().indices()?;
//! # let [output] = rig.declaration().audio_outputs().indices()?;
//! # rig.audio_input_mut(input).plane_mut(0).fill(1.0);
//! # rig.run(Samples::new(4), OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO))?;
//! # assert_eq!(rig.audio_output(output).plane(0), [0.5; 4]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! ## Testing it
//!
//! `testing::NodeRig` runs one node without a graph. It is behind the `testing`
//! feature, so turn that on in `[dev-dependencies]`.
//!
//! Fill the input, run one block of four frames and read the output (a *frame* is one sample for
//! each channel):
//!
//! ```
//! # use tutti_buffers::{ChannelMap, Float};
//! # use tutti_graph_node::{Declaration, Io, Node, PrepareContext, PrepareError, Processor};
//! # use tutti_units::Real;
//! # struct Gain(f64);
//! # struct GainProcessor<F> { gain: F }
//! # impl<F: Float> Node<F> for Gain {
//! #     fn prepare(&mut self, _: &mut PrepareContext<'_>)
//! #         -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
//! #         let mut declaration = Declaration::new();
//! #         declaration.audio_input(ChannelMap::STEREO);
//! #         declaration.audio_output(ChannelMap::STEREO);
//! #         Ok((declaration, Box::new(GainProcessor { gain: F::from_design(self.0) })))
//! #     }
//! # }
//! # impl<F: Float> Processor<F> for GainProcessor<F> {
//! #     fn process(&mut self, io: &mut Io<'_, '_, F>) {
//! #         let (inputs, mut outputs) = io.audio();
//! #         for ((_, input), (_, mut output)) in inputs.iter().zip(outputs.iter_mut()) {
//! #             for (from, to) in input.iter().zip(output.iter_mut()) {
//! #                 for (x, y) in from.iter().zip(to.iter_mut()) { *y = *x * self.gain; }
//! #             }
//! #         }
//! #     }
//! # }
//! use tutti_graph_node::testing::NodeRig;
//! use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
//! use tutti_units::{Frame, Samples};
//!
//! let mut rig = NodeRig::<f32>::prepare(&mut Gain(0.5), RenderConfig::default())?;
//! let [input] = rig.declaration().audio_inputs().indices()?;
//! let [output] = rig.declaration().audio_outputs().indices()?;
//! rig.audio_input_mut(input).plane_mut(0).fill(1.0);
//! rig.audio_input_mut(input).plane_mut(1).fill(-1.0);
//!
//! // Where the block sits in time. Zero everywhere: the start of a graph with no latency.
//! let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
//! rig.run(Samples::new(4), start)?;
//! assert_eq!(rig.audio_output(output).plane(0), [0.5; 4]);
//! assert_eq!(rig.audio_output(output).plane(1), [-0.5; 4]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # A parameter you can change while it plays
//!
//! A processor cannot be reached from outside once the graph has it. So the node and the
//! processor share a value, and your program keeps a handle to it. For one number an atomic is
//! enough. It is read once per block, and nothing locks:
//!
//! ```
//! use std::sync::Arc;
//! use std::sync::atomic::{AtomicU32, Ordering};
//! use tutti_buffers::ChannelMap;
//! use tutti_graph_node::testing::NodeRig;
//! use tutti_graph_node::{
//!     Alignment, Arrival, AudioInput, AudioOutput, Declaration, Io, Node, OutputFrame,
//!     PrepareContext, PrepareError, Processor, RenderConfig,
//! };
//! use tutti_units::{Frame, Samples};
//!
//! /// The gain, as the bits of an `f32`. Clone it to keep a handle.
//! struct Gain(Arc<AtomicU32>);
//!
//! struct GainProcessor {
//!     input: AudioInput,
//!     output: AudioOutput,
//!     gain: Arc<AtomicU32>,
//! }
//!
//! impl Node<f32> for Gain {
//!     fn prepare(
//!         &mut self,
//!         _: &mut PrepareContext<'_>,
//!     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//!         let mut declaration = Declaration::new();
//!         // Each call that adds a port returns its index. Keep it to find the port again.
//!         let input = declaration.audio_input(ChannelMap::MONO);
//!         let output = declaration.audio_output(ChannelMap::MONO);
//!         let gain = Arc::clone(&self.0);
//!         Ok((declaration, Box::new(GainProcessor { input, output, gain })))
//!     }
//! }
//!
//! impl Processor<f32> for GainProcessor {
//!     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//!         let gain = f32::from_bits(self.gain.load(Ordering::Relaxed));
//!         let (inputs, mut outputs) = io.audio();
//!         let input = inputs.get(self.input);
//!         let mut output = outputs.get_mut(self.output);
//!         for (x, y) in input.plane(0).iter().zip(output.plane_mut(0)) {
//!             *y = x * gain;
//!         }
//!     }
//! }
//!
//! let handle = Arc::new(AtomicU32::new(1.0f32.to_bits()));
//! let mut node = Gain(Arc::clone(&handle));
//! let mut rig = NodeRig::prepare(&mut node, RenderConfig::default())?;
//! let [input] = rig.declaration().audio_inputs().indices()?;
//! let [output] = rig.declaration().audio_outputs().indices()?;
//! rig.audio_input_mut(input).plane_mut(0).fill(1.0);
//! let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
//!
//! rig.run(Samples::new(4), start)?;
//! assert_eq!(rig.audio_output(output).plane(0), [1.0; 4]);
//!
//! // Turn it down. The next block hears it.
//! handle.store(0.25f32.to_bits(), Ordering::Relaxed);
//! rig.run(Samples::new(4), start)?;
//! assert_eq!(rig.audio_output(output).plane(0), [0.25; 4]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! A real gain would glide to the new value over a few milliseconds, to avoid a click. The `Param`
//! type of [`tutti-param`](https://github.com/tutti-audio/tutti-units/tree/main/crates/tutti-param)
//! is such an atomic for a value with a unit, such as a gain or a frequency. For a larger value,
//! such as a table, see [`PrepareContext::reader`].
//!
//! # Events
//!
//! *Events* are MIDI 2.0 universal packets ([`Ump`](tutti_ump::Ump)), each with its *offset*, the
//! frame of the block it happens at. A declaration adds event ports as it adds audio ports.
//!
//! This gate passes audio while a note is on, at a volume set by the note's velocity. It changes
//! on the exact frame of each event:
//!
//! ```
//! use tutti_buffers::{ChannelMap, MaxBlock};
//! use tutti_events::Timed;
//! use tutti_graph_node::testing::NodeRig;
//! use tutti_graph_node::{
//!     Alignment, Arrival, AudioInput, AudioOutput, Declaration, EventInput, Io, Node,
//!     OutputFrame, PrepareContext, PrepareError, Processor, RenderConfig,
//! };
//! use tutti_ump::Ump;
//! use tutti_units::{Frame, Samples};
//!
//! struct Gate;
//!
//! struct GateProcessor {
//!     notes: EventInput,
//!     input: AudioInput,
//!     output: AudioOutput,
//!     /// The volume now. It carries over from one block to the next.
//!     volume: f32,
//!     /// The volume at each frame of a block, allocated in `prepare`.
//!     volumes: Vec<f32>,
//! }
//!
//! impl Node<f32> for Gate {
//!     fn prepare(
//!         &mut self,
//!         cx: &mut PrepareContext<'_>,
//!     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//!         let mut declaration = Declaration::new();
//!         let notes = declaration.event_input();
//!         let input = declaration.audio_input(ChannelMap::MONO);
//!         let output = declaration.audio_output(ChannelMap::MONO);
//!         // No block is longer than this, so `process` never needs to grow the buffer.
//!         let longest = cx.config().max_block().samples().get();
//!         let volumes = vec![0.0; longest];
//!         let processor = GateProcessor { notes, input, output, volume: 0.0, volumes };
//!         Ok((declaration, Box::new(processor)))
//!     }
//! }
//!
//! impl Processor<f32> for GateProcessor {
//!     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//!         let volumes = &mut self.volumes[..io.block_frames().get()];
//!         // Events come sorted by offset.
//!         let mut from = 0;
//!         for event in io.event_input(self.notes).iter() {
//!             let at = event.offset.get();
//!             volumes[from..at].fill(self.volume);
//!             from = at;
//!             // A MIDI 1.0 voice message: status in bits 20 to 23, velocity in the low 7 bits.
//!             let word = event.value.words()[0];
//!             match (word >> 20) & 0xF {
//!                 0x9 => self.volume = (word & 0x7F) as f32 / 127.0,
//!                 0x8 => self.volume = 0.0,
//!                 _ => {}
//!             }
//!         }
//!         volumes[from..].fill(self.volume);
//!
//!         let (inputs, mut outputs) = io.audio();
//!         let input = inputs.get(self.input);
//!         let mut output = outputs.get_mut(self.output);
//!         for ((x, y), volume) in input.plane(0).iter().zip(output.plane_mut(0)).zip(&*volumes) {
//!             *y = x * volume;
//!         }
//!     }
//! }
//!
//! let mut rig = NodeRig::prepare(&mut Gate, RenderConfig::default())?;
//! let [notes] = rig.declaration().event_inputs().indices()?;
//! let [input] = rig.declaration().audio_inputs().indices()?;
//! let [output] = rig.declaration().audio_outputs().indices()?;
//! rig.audio_input_mut(input).plane_mut(0).fill(1.0);
//!
//! // Note 60 on at full velocity on frame 2, off on frame 4.
//! let frames = Samples::new(6);
//! let mut events = rig.event_input_mut(notes).events_mut(frames);
//! for (at, word) in [(2, 0x2090_3C7F), (4, 0x2080_3C00)] {
//!     let value = Ump::masked([word, 0, 0, 0]);
//!     events.push(Timed { offset: Samples::new(at), value })?;
//! }
//! rig.run(frames, OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO))?;
//! assert_eq!(rig.audio_output(output).plane(0), [0.0, 0.0, 1.0, 1.0, 0.0, 0.0]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! A node can also send events, or edit the ones passing through it. See [`Io::event_output`] and
//! [`Io::event_in_place`]. An output states its *rate*, the most events it sends in any span of one
//! largest block ([`Rate`]).
//!
//! # Latency, and sound that outlasts the input
//!
//! *Latency* is how many frames late a node's output is because of its processing. A limiter that
//! looks ahead has latency. An echo does not, since its delay is meant to be heard. The graph
//! delays other paths to match.
//!
//! A node's *tail* is what it still plays of itself after its input stops, such as the repeats of
//! an echo. It does not count the latency: after its input stops, a node sounds for its latency
//! and its tail. No method declares the tail. A node keeps being called, and says when it has
//! nothing left with [`Io::report_idle`]. The crate `tutti-graph-idle` counts the frames for it.
//!
//! This node plays its input four frames late, and declares that as latency:
//!
//! ```
//! use tutti_buffers::ChannelMap;
//! use tutti_graph_idle::Idle;
//! use tutti_graph_node::testing::NodeRig;
//! use tutti_graph_node::{
//!     Alignment, Arrival, AudioInput, AudioOutput, Declaration, Io, Node, OutputFrame,
//!     PrepareContext, PrepareError, Processor, RenderConfig,
//! };
//! use tutti_units::{Frame, Latency, Samples, Tail};
//!
//! struct Lookahead;
//!
//! struct LookaheadProcessor {
//!     input: AudioInput,
//!     output: AudioOutput,
//!     /// The last four input samples, oldest at `next`.
//!     ring: [f32; 4],
//!     next: usize,
//!     /// Counts the silence, and says when the node may rest.
//!     idle: Idle,
//! }
//!
//! impl Node<f32> for Lookahead {
//!     fn prepare(
//!         &mut self,
//!         _: &mut PrepareContext<'_>,
//!     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//!         let mut declaration = Declaration::new();
//!         let input = declaration.audio_input(ChannelMap::MONO);
//!         let output = declaration.audio_output(ChannelMap::MONO);
//!         let latency = Latency::new(Samples::new(4)).unwrap();
//!         declaration.set_latency(latency);
//!         let idle = Idle::new(latency, Tail::None);
//!         let processor = LookaheadProcessor { input, output, ring: [0.0; 4], next: 0, idle };
//!         Ok((declaration, Box::new(processor)))
//!     }
//! }
//!
//! impl Processor<f32> for LookaheadProcessor {
//!     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//!         let silent = io.audio_input_is_silent(self.input);
//!         let frames = io.block_frames();
//!         self.idle.start_block(io.output_frame(), frames);
//!         let (inputs, mut outputs) = io.audio();
//!         let input = inputs.get(self.input);
//!         let mut output = outputs.get_mut(self.output);
//!         for (x, y) in input.plane(0).iter().zip(output.plane_mut(0)) {
//!             *y = self.ring[self.next];
//!             self.ring[self.next] = *x;
//!             self.next = (self.next + 1) % self.ring.len();
//!         }
//!         // True once the four frames of latency have passed in silence.
//!         if self.idle.rest(silent, frames, || self.ring = [0.0; 4]) {
//!             io.report_idle();
//!         }
//!     }
//! }
//!
//! let mut rig = NodeRig::prepare(&mut Lookahead, RenderConfig::default())?;
//! assert_eq!(rig.declaration().latency().get(), Samples::new(4));
//! let [input] = rig.declaration().audio_inputs().indices()?;
//! let [output] = rig.declaration().audio_outputs().indices()?;
//! let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
//! // Let the rig skip the node when a graph would.
//! rig.honour_idle(true);
//!
//! // One click in on frame 0 comes out on frame 4.
//! rig.audio_input_mut(input).plane_mut(0)[0] = 1.0;
//! rig.run(Samples::new(8), start)?;
//! assert_eq!(rig.audio_output(output).plane(0), [0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
//!
//! // Silence in: one more call, in which the node reports idle. After that it is skipped.
//! rig.silence_audio_input(input);
//! rig.run(Samples::new(8), start)?;
//! assert!(!rig.is_skipped() && rig.has_reported_idle());
//! rig.silence_audio_input(input);
//! rig.run(Samples::new(8), start)?;
//! assert!(rig.is_skipped());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # What `process` must not do
//!
//! The audio thread has a deadline, so [`Processor::process`] never:
//!
//! - allocates or frees memory;
//! - locks, or waits for anything;
//! - logs or prints (`tracing`, `log`, `println!`);
//! - keeps a reference from its [`Io`] after it returns.
//!
//! It also writes every sample of every audio output, on every call. When the call starts, a
//! graph has filled the output with silence in a release build and with NaN in a debug build, so
//! a node never reads it or adds to it first. It must not keep a NaN or an infinity from its input
//! in its own state.
//!
//! A panic does not stop the graph. The graph catches it, and the node is silent from then on.
//!
//! # Which type do you need?
//!
//! - To list your ports and latency: [`Declaration`].
//! - To read and write one block: [`Io`].
//! - To know the sample rate and the largest block: [`RenderConfig`], from
//!   [`PrepareContext::config`].
//! - To send events: [`EventWriter`].
//! - To rest while there is nothing to do: [`Io::report_idle`], [`Io::rest_audio`] and
//!   [`Processor::wakes`].
//! - To end notes when your node is removed: [`Declaration::set_final_call`] and
//!   [`Processor::end`].
//! - To test a node: the `testing` module.
//!
//! # Words used here
//!
//! - A *port* is where a cable plugs in: an input, an output, or an *in-place* port, which is one
//!   buffer used as both. Its number is its *port index*, such as [`AudioInput`].
//! - A cable, or *wire*, starts at a *source* and ends at a *sink*.
//! - A *block* is the frames computed in one call: at least one, at most
//!   [`RenderConfig::max_block`].
//! - The *output frame* of a block is when its first input frame is heard at the graph's outputs
//!   ([`Io::output_frame`]).
//!
//! # Work away from the audio thread
//!
//! A node that reads a file does not read it in [`Processor::process`]. It hands the reading over
//! as [`BackgroundWork`] with [`Node::take_work`], and its processor
//! [notifies](PrepareContext::notifier) it when more is wanted. See [`BackgroundWork`].
//!
//! # Re-exports
//!
//! The crates whose types a node names are re-exported, so this crate is the only one you add:
//! [`tutti_buffers`], [`tutti_events`], [`tutti_ump`], [`tutti_units`] and [`arc_lend`].
//!
//! # Crate features
//!
//! - `testing` (off by default): the `testing` module, which runs one node without a graph. Do
//!   not turn it on in a shipped build.
//!
//! The crate needs `std`. It has no `unsafe` code.
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod commit;
mod context;
mod continuity;
mod declaration;
mod io;
mod key;
mod node;
mod port;
mod rate;
mod rate_limiter;
mod report;
mod running;
mod work;

#[cfg(feature = "testing")]
#[cfg_attr(docsrs, doc(cfg(feature = "testing")))]
pub mod testing;

pub use commit::Commit;
pub use context::PrepareContext;
pub use continuity::Continuity;
pub use declaration::{
    Declaration, DeclarationError, MAX_PORTS_PER_KIND, PortKind, PortLabel, Ports, TooManyPorts,
    WrongPortCount,
};
pub use io::{
    Alignment, Arrival, AudioInputs, AudioOutputs, Io, IoError, OutputFrame, PortViews,
    RestSlotsError,
};
pub use key::NodeKey;
pub use node::{
    MAX_BLOCKS_BEFORE_COMMIT_STARTS, Node, PrepareError, Processor, RenderConfig, RenderMode,
};
pub use port::{
    AudioInPlace, AudioInput, AudioOutput, AudioSink, AudioSource, EventInPlace, EventInput,
    EventOutput, EventSink, EventSource, PortIndex,
};
pub use rate::{FixedRate, OutputRate, Rate, RelativeRate};
pub use rate_limiter::{EventPortState, EventWriter, RateLimiter, RingTooLarge};
pub use report::{ErrorReceiver, ErrorReporter};
pub use running::{Running, RunningReader, RunningWriter, running_gauge};
pub use work::{BackgroundWork, Due, Readiness, WorkContext, WorkError};

// The crates whose types and traits appear in the signatures above.
/// The `Publisher` and `Reader` that [`PrepareContext::reader`] takes and returns.
pub use arc_lend;
/// The channel layouts and views of audio, such as `ChannelMap`.
pub use tutti_buffers;
/// The events a node reads and writes, such as `Timed`.
pub use tutti_events;
// `Notifier` and `Notifiers`, which work and a graph take.
pub use tutti_rt_notify;
// `Generation`, the ticket of a commit.
pub use tutti_rt_seqlock;
/// The MIDI packet of an event, `Ump`.
pub use tutti_ump;
/// The units, such as `Samples` and `SampleRate`.
pub use tutti_units;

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

// The README's examples are compiled as tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
