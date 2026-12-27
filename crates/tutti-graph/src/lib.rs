//! An audio graph: nodes joined by wires, computed block by block, and changed while it plays.
//!
//! Picture boxes joined by cables. Each box (a *node*) makes or changes sound, and each cable (a
//! *wire*) carries it on. The graph computes the sound a *block* (a short run of samples) at a
//! time, on an audio thread that must never wait.
//!
//! You build and edit the [`Graph`] on one thread. A [`Renderer`] plays it on another, typically
//! inside an audio device's callback.
//!
//! # Quick start
//!
//! Two nodes: a source that writes one value on every sample, and a gain that multiplies it.
//! Writing a node takes two types: a [`Node`], which names its ports and builds its DSP, and a
//! [`Processor`], which the audio thread calls once a block:
//!
//! ```
//! use tutti_graph::{
//!     AudioInput, AudioOutput, ChannelMap, Declaration, Graph, Io, Node, NodeKey, Port,
//!     PrepareContext, PrepareError, Processor, Samples, Wire,
//! };
//!
//! /// A source: the same value on every sample.
//! struct Constant(f32);
//! struct ConstantProcessor {
//!     output: AudioOutput,
//!     value: f32,
//! }
//!
//! impl Node<f32> for Constant {
//!     fn prepare(
//!         &mut self,
//!         _: &mut PrepareContext<'_>,
//!     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//!         let mut declaration = Declaration::new();
//!         let output = declaration.audio_output(ChannelMap::MONO);
//!         Ok((declaration, Box::new(ConstantProcessor { output, value: self.0 })))
//!     }
//! }
//!
//! impl Processor<f32> for ConstantProcessor {
//!     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//!         io.audio_output(self.output).plane_mut(0).fill(self.value);
//!     }
//! }
//!
//! /// Multiplies its input by a number.
//! struct Gain(f32);
//! struct GainProcessor {
//!     input: AudioInput,
//!     output: AudioOutput,
//!     gain: f32,
//! }
//!
//! impl Node<f32> for Gain {
//!     fn prepare(
//!         &mut self,
//!         _: &mut PrepareContext<'_>,
//!     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//!         let mut declaration = Declaration::new();
//!         let input = declaration.audio_input(ChannelMap::MONO);
//!         let output = declaration.audio_output(ChannelMap::MONO);
//!         let processor = GainProcessor { input, output, gain: self.0 };
//!         Ok((declaration, Box::new(processor)))
//!     }
//! }
//!
//! impl Processor<f32> for GainProcessor {
//!     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//!         let (inputs, mut outputs) = io.audio();
//!         let input = inputs.get(self.input);
//!         let mut output = outputs.get_mut(self.output);
//!         for (out, sample) in output.plane_mut(0).iter_mut().zip(input.plane(0)) {
//!             *out = sample * self.gain;
//!         }
//!     }
//! }
//!
//! // The graph, and the renderer that plays it. No worker threads here.
//! let parts = Graph::<f32>::builder().workers(0).build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // Each node gets a key you choose. `add` returns the node's ports.
//! let (source, gain) = (NodeKey::new(1), NodeKey::new(2));
//! let [source_out] = graph.add(source, Constant(1.0))?.audio_outputs().indices()?;
//! let gain_ports = graph.add(gain, Gain(0.5))?;
//! let [gain_in] = gain_ports.audio_inputs().indices()?;
//! let [gain_out] = gain_ports.audio_outputs().indices()?;
//!
//! // An *output* is where sound leaves the graph.
//! let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
//! graph.connect(Wire::audio(Port::new(source, source_out), Port::new(gain, gain_in)))?;
//! graph.connect(Wire::audio(Port::new(gain, gain_out), speaker))?;
//!
//! // Nothing changes for the listener until you commit the edits.
//! graph.commit()?;
//!
//! // On the audio thread: render 64 samples. The closure gets each output's samples.
//! let mut heard = Vec::new();
//! renderer.render(Samples::new(64), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
//! assert_eq!(heard, [0.5; 64]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Changing it while it plays
//!
//! An *edit* (add, remove, connect, disconnect) changes the graph on your thread only.
//! [`commit`](Graph::commit) sends every edit since the last one, and the renderer takes them all
//! at the start of one block. The sound never stops in between.
//!
//! Here a second source joins the gain's input, where the two wires are summed:
//!
//! ```
//! # use tutti_graph::{
//! #     AudioInput, AudioOutput, ChannelMap, Declaration, Graph, Io, Node, NodeKey, Port,
//! #     PrepareContext, PrepareError, Processor, Samples, Wire,
//! # };
//! # struct Constant(f32);
//! # struct ConstantProcessor { output: AudioOutput, value: f32 }
//! # impl Node<f32> for Constant {
//! #     fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//! #         let mut declaration = Declaration::new();
//! #         let output = declaration.audio_output(ChannelMap::MONO);
//! #         Ok((declaration, Box::new(ConstantProcessor { output, value: self.0 })))
//! #     }
//! # }
//! # impl Processor<f32> for ConstantProcessor {
//! #     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//! #         io.audio_output(self.output).plane_mut(0).fill(self.value);
//! #     }
//! # }
//! # struct Gain(f32);
//! # struct GainProcessor { input: AudioInput, output: AudioOutput, gain: f32 }
//! # impl Node<f32> for Gain {
//! #     fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//! #         let mut declaration = Declaration::new();
//! #         let input = declaration.audio_input(ChannelMap::MONO);
//! #         let output = declaration.audio_output(ChannelMap::MONO);
//! #         Ok((declaration, Box::new(GainProcessor { input, output, gain: self.0 })))
//! #     }
//! # }
//! # impl Processor<f32> for GainProcessor {
//! #     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//! #         let (inputs, mut outputs) = io.audio();
//! #         let input = inputs.get(self.input);
//! #         let mut output = outputs.get_mut(self.output);
//! #         for (out, sample) in output.plane_mut(0).iter_mut().zip(input.plane(0)) {
//! #             *out = sample * self.gain;
//! #         }
//! #     }
//! # }
//! # let parts = Graph::<f32>::builder().workers(0).build()?;
//! # let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//! # let (source, gain) = (NodeKey::new(1), NodeKey::new(2));
//! # let [source_out] = graph.add(source, Constant(1.0))?.audio_outputs().indices()?;
//! # let gain_ports = graph.add(gain, Gain(0.5))?;
//! # let [gain_in] = gain_ports.audio_inputs().indices()?;
//! # let [gain_out] = gain_ports.audio_outputs().indices()?;
//! # let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
//! # graph.connect(Wire::audio(Port::new(source, source_out), Port::new(gain, gain_in)))?;
//! # graph.connect(Wire::audio(Port::new(gain, gain_out), speaker))?;
//! # graph.commit()?;
//! # renderer.render(Samples::new(64), |_, _, _| {});
//! // ...the graph of the quick start, playing. Add a second source into the gain.
//! let second = NodeKey::new(4);
//! let [second_out] = graph.add(second, Constant(0.25))?.audio_outputs().indices()?;
//! graph.connect(Wire::audio(Port::new(second, second_out), Port::new(gain, gain_in)))?;
//! let ticket = graph.commit()?;
//! assert!(!graph.is_running(ticket)); // Sent, but no block has started since.
//!
//! let mut heard = Vec::new();
//! renderer.render(Samples::new(64), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
//! assert!(graph.is_running(ticket));
//! assert_eq!(heard, [(1.0 + 0.25) * 0.5; 64]);
//!
//! // Removing a node removes its wires too.
//! graph.remove(source)?;
//! graph.commit()?;
//! heard.clear();
//! renderer.render(Samples::new(64), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
//! assert_eq!(heard, [0.25 * 0.5; 64]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Work away from the audio thread
//!
//! A node that reads a file, or does anything else that may block, hands it over as
//! [`BackgroundWork`] with [`Node::take_work`]. [`GraphParts::work_queue`] serves it on threads you
//! start: call [`WorkQueue::run`] on two or more, or [`WorkQueue::run_for`] from a loop where no
//! thread may block. [`Graph::is_ready`] says when every node can start, and
//! [`Graph::add_change_notifier`] tells when to ask again. `examples/background_work.rs` is a whole
//! program.
//!
//! # Replacing a node
//!
//! A node removed and added under its key again is another node: the old one ends what it
//! started, and the new one starts fresh. A node can instead
//!
//! - carry the old one on, so that notes and events on their way are kept
//!   ([`Continuity`]);
//! - be told of each commit the renderer takes ([`Declaration::set_adoption_call`]).
//!
//! [`Graph::running`] says which commit plays and since which frame.
//! `examples/replace_a_node.rs` shows them together.
//!
//! # Reading what it reports
//!
//! The library prints and logs nothing. It reports numbers you read when you like:
//!
//! ```
//! # use tutti_graph::{ChannelMap, Graph, NodeKey, Samples};
//! # let parts = Graph::<f32>::builder().workers(0).build()?;
//! # let (mut graph, mut renderer, log) = (parts.graph, parts.renderer, parts.log);
//! # graph.add_output(NodeKey::new(1), ChannelMap::MONO)?;
//! # graph.commit()?;
//! renderer.render(Samples::new(64), |_, _, _| {});
//! assert_eq!(graph.metrics().frames_rendered(), 64);
//! assert_eq!(graph.output_latency().get(), Samples::ZERO);
//! assert_eq!(log.try_iter().count(), 0); // No node logged anything.
//!
//! // Free what the renderer has finished with: call this now and then.
//! graph.reclaim();
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! [`node_metrics`](Graph::node_metrics) says how long one node's last call took and whether it
//! panicked. A node that panics is silenced, and the rest of the graph plays on.
//!
//! Nodes may also log records, which you read from the [`LogDrain`]. Unless you set another level,
//! only warnings and errors are kept.
//!
//! # Latency compensation
//!
//! Some nodes are late: a look-ahead limiter gives out each sample a few samples after it came in.
//! That delay is its *latency*. The graph delays the other paths to match, so that sounds that
//! started together still arrive together.
//!
//! A source here reaches the output twice, directly and through a node of 4 samples of latency:
//!
//! ```
//! # use tutti_graph::{AudioInput, AudioOutput, ChannelMap, Declaration, Graph, Io, Node, NodeKey, Port,
//! #     PrepareContext, PrepareError, Processor, Samples, Wire};
//! use tutti_graph::Latency;
//! # struct Constant(f32);
//! # struct ConstantProcessor { output: AudioOutput, value: f32 }
//! # impl Node<f32> for Constant {
//! #     fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//! #         let mut declaration = Declaration::new();
//! #         let output = declaration.audio_output(ChannelMap::MONO);
//! #         Ok((declaration, Box::new(ConstantProcessor { output, value: self.0 })))
//! #     }
//! # }
//! # impl Processor<f32> for ConstantProcessor {
//! #     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//! #         io.audio_output(self.output).plane_mut(0).fill(self.value);
//! #     }
//! # }
//!
//! /// Gives its input out 4 samples late, and says so.
//! struct Late;
//! struct LateProcessor {
//!     input: AudioInput,
//!     output: AudioOutput,
//!     waiting: [f32; 4],
//!     next: usize,
//! }
//!
//! impl Node<f32> for Late {
//!     fn prepare(
//!         &mut self,
//!         _: &mut PrepareContext<'_>,
//!     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//!         let mut declaration = Declaration::new();
//!         let input = declaration.audio_input(ChannelMap::MONO);
//!         let output = declaration.audio_output(ChannelMap::MONO);
//!         declaration.set_latency(Latency::new(Samples::new(4)).unwrap());
//!         let processor = LateProcessor { input, output, waiting: [0.0; 4], next: 0 };
//!         Ok((declaration, Box::new(processor)))
//!     }
//! }
//! // `process` swaps each input sample with the one that came in 4 samples before.
//! impl Processor<f32> for LateProcessor {
//!     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//!         let (inputs, mut outputs) = io.audio();
//!         let input = inputs.get(self.input);
//!         let mut output = outputs.get_mut(self.output);
//!         for (out, &sample) in output.plane_mut(0).iter_mut().zip(input.plane(0)) {
//!             *out = core::mem::replace(&mut self.waiting[self.next], sample);
//!             self.next = (self.next + 1) % 4;
//!         }
//!     }
//! }
//!
//! # let parts = Graph::<f32>::builder().workers(0).build()?;
//! # let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//! let (source, late) = (NodeKey::new(1), NodeKey::new(2));
//! let [source_out] = graph.add(source, Constant(1.0))?.audio_outputs().indices()?;
//! let late_ports = graph.add(late, Late)?;
//! let [late_in] = late_ports.audio_inputs().indices()?;
//! let [late_out] = late_ports.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
//! graph.connect(Wire::audio(Port::new(source, source_out), Port::new(late, late_in)))?;
//! graph.connect(Wire::audio(Port::new(late, late_out), speaker))?;
//! graph.connect(Wire::audio(Port::new(source, source_out), speaker))?;
//! graph.commit()?;
//!
//! let mut heard = Vec::new();
//! renderer.render(Samples::new(16), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
//! // The direct path waits too: nothing for 4 samples, then both at once.
//! assert_eq!(heard[..4], [0.0; 4]);
//! assert_eq!(heard[4..], [2.0; 12]);
//! assert_eq!(graph.output_latency().get(), Samples::new(4));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Time, tempo and transport
//!
//! The graph has no *transport* (play, stop, position, tempo or loop). It counts frames only (a
//! *frame* is one sample on every channel).
//!
//! A node that follows your transport reads it at [`Io::output_frame`], the frame at which its
//! block is heard. [`Io::output_follows_on`] tells it when that frame has jumped.
//!
//! # What do you want to do?
//!
//! - **Write a node.** Implement [`Node`] and [`Processor`]. The ports and latency go in a
//!   [`Declaration`], and the audio thread reads and writes through an [`Io`].
//! - **Change the graph.** [`add`](Graph::add), [`add_output`](Graph::add_output),
//!   [`connect`](Graph::connect), [`disconnect`](Graph::disconnect) and
//!   [`remove`](Graph::remove), then [`commit`](Graph::commit).
//! - **Send MIDI between nodes.** Wires also carry *events*; see
//!   the example of [sending events](Graph::connect).
//! - **Change a node's table or file while it plays.** See
//!   the example of [reading a shared table](Graph::reclaim).
//! - **Set the sample rate, block size or threads.** Use [`GraphBuilder`].
//!
//! # Events
//!
//! An *event* is a MIDI 2.0 packet ([`Ump`]) at a sample position in a block ([`Timed`]). Each
//! event output states a *rate*: the most events it gives in any stretch of
//! [`max_block`](RenderConfig::max_block) samples. The count starts again when a node gets a new
//! state under the same key, and a delayed wire with no room for the extra events loses and counts
//! them ([`Metrics::lost_line_events`]).
//!
//! A [`FixedRate`] is a number of its own. A [`RelativeRate`] follows the node's event inputs, for
//! a node that passes events on. The graph sizes its buffers from the rates, and refuses and
//! counts a push past one ([`NodeMetrics::refused_events`]).
//!
//! # Threads
//!
//! [`Graph`] and [`LogDrain`] are `Send` and `Sync` and stay on ordinary threads. The
//! [`Renderer`] is `Send` and goes to the audio thread. No method of the graph waits for it.
//!
//! The renderer shares each block with worker threads, which the builder starts. The output is the
//! same, sample for sample, with any number of them.
//!
//! # Memory
//!
//! The renderer never allocates or frees. What it has finished with comes back to the graph, and
//! [`Graph::reclaim`] frees it.
//!
//! The graph's memory grows as it needs, as a `Vec` does. You can cap it with
//! [`GraphBuilder::memory_limit`].
//!
//! # Re-exports
//!
//! The types you need to build and play a graph are at the root of this crate, and in its
//! [`port`], [`topology`], [`log`] and [`pool`] modules. Where an item is there, use that path.
//!
//! The crates those types come from are also re-exported whole, such as [`tutti_units`] and
//! [`tutti_buffers`]. Take from them what this crate does not name itself.
//!
//! # Crate features
//!
//! None. The crate needs the standard library and native 64-bit atomics.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-graph needs native 64-bit atomics: it runs a graph whose state its threads \
     share. There is no pure form of the graph: call the processors of tutti-dsp on \
     tutti-buffers views."
);

mod builder;
mod graph;
mod lifetime;
mod link;
mod nodes;
mod priority;
mod store;
mod work;
mod workers;

pub use builder::{GraphBuildError, GraphBuilder, GraphParts};
pub use graph::{AddError, CommitError, Graph};
pub use work::{WorkHandle, WorkQueue};

pub use tutti_buffers::{Block, ChannelMap, Float, MaxBlock, Planes, PlanesMut};
pub use tutti_events::{Events, PushError, Timed};
pub use tutti_graph_memory::{AllocError, Memory};
// What a node's work is made of.
pub use tutti_graph_node::{
    Alignment, Arrival, AudioInPlace, AudioInput, AudioInputs, AudioOutput, AudioOutputs,
    Declaration, DeclarationError, EventInPlace, EventInput, EventOutput, EventWriter, FixedRate,
    Io, Node, OutputFrame, OutputRate, PrepareContext, PrepareError, Processor, Rate, RelativeRate,
    RenderConfig, RenderMode, RingTooLarge,
};
pub use tutti_graph_node::{
    BackgroundWork, Continuity, Due, Readiness, Running, WorkContext, WorkError,
};
pub use tutti_graph_plan::CompileError;
pub use tutti_graph_render::{BuildError, LogDrain, Metrics, NodeMetrics, Renderer};
pub use tutti_graph_spec::{EditError, NodeKey, Port, Signal, VerifyError, Wire};
// What a graph and a work notify with.
pub use tutti_rt_notify::{Notifier, Notifiers};
pub use tutti_rt_seqlock::Generation;
pub use tutti_ump::Ump;
pub use tutti_units::{Frame, Latency, SampleRate, Samples, Seconds};

// The crates whose types and traits appear in the signatures above.
/// The values a node reads while its owner changes them: see [`PrepareContext::reader`].
pub use arc_lend;
/// The channel layouts and views of audio, such as [`ChannelMap`].
pub use tutti_buffers;
/// The events a node reads and writes, such as [`Timed`].
pub use tutti_events;
/// The graph's [`Memory`].
pub use tutti_graph_memory;
/// What a node implements, such as [`Node`].
pub use tutti_graph_node;
/// What wakes the work of a node: see [`Notifiers`].
pub use tutti_graph_node::tutti_rt_notify;
/// The compiler, which gives [`CompileError`].
pub use tutti_graph_plan;
/// The worker threads, and how to start them.
pub use tutti_graph_pool;
/// The [`Renderer`] and what it reports.
pub use tutti_graph_render;
/// The graph as data: keys, ports and wires.
pub use tutti_graph_spec;
/// The records a [`LogDrain`] hands you.
pub use tutti_rt_log;
/// The [`Generation`] of a commit.
pub use tutti_rt_seqlock;
/// The MIDI packet of an event, [`Ump`].
pub use tutti_ump;
/// The units, such as [`Samples`] and [`SampleRate`].
pub use tutti_units;

/// The two ends of a wire, and the lists of a node's ports.
///
/// A wire starts at a *source* and ends at a *sink*. A source is an output, and a sink is an
/// input. An *in-place* port, one buffer that is both input and output, can be either.
///
/// The ports themselves are at the crate root, such as [`AudioInput`] and [`EventOutput`].
pub mod port {
    pub use tutti_graph_node::{
        AudioSink, AudioSource, EventSink, EventSource, MAX_PORTS_PER_KIND, PortIndex, PortKind,
        PortLabel, Ports, TooManyPorts, WrongPortCount,
    };
}

/// The graph as data, which [`Graph::topology`] returns.
///
/// A [`Topology`](topology::Topology) holds the nodes and wires, and computes when each input
/// arrives and how many events each port carries.
pub mod topology {
    pub use tutti_graph_spec::{
        DrainingWire, EventRates, GenerationRange, Lifetimes, Site, Timing, Topology,
    };
}

/// The records that nodes log, which a [`LogDrain`] hands you.
pub mod log {
    pub use tutti_rt_log::{Level, LevelFilter, Lost, Record, Value};
}

/// Types for starting the worker threads yourself, with [`GraphBuilder::spawn_handler`].
pub mod pool {
    pub use tutti_graph_pool::{ThreadBuilder, ThreadPoolBuildError};
}

// A control thread owns the graph and others may read it, so it is `Send + Sync`.
const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<Graph<f32>>();
    send_sync::<LogDrain>();
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
