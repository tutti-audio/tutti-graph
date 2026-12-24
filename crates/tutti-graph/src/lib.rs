//! A realtime audio graph: nodes wired together, edited on a control thread and rendered on
//! the audio thread without allocating, locking or waiting.
//!
//! A graph has two halves. The [`Graph`] holds the nodes and wires an app wants and lives on a
//! control thread; the [`Renderer`] renders blocks and lives on the audio thread, typically in a
//! device's callback. An edit changes the graph at once and sends nothing. A
//! [`commit`](Graph::commit) compiles the whole graph into a verified plan and sends it, and the
//! renderer adopts it whole at the start of a block, so every edit between two commits takes
//! effect at one block boundary.
//!
//! # Building a graph
//!
//! [`Graph::builder`] makes both halves and the [`LogDrain`] of what nodes log. Every setting has a
//! default: 48 kHz, blocks of at most 512 frames, a worker thread per spare core.
//!
//! ```
//! use tutti_graph::{Graph, MaxBlock, SampleRate, Samples};
//!
//! let parts = Graph::<f32>::builder()
//!     .sample_rate(SampleRate::HZ_44100)
//!     .max_block(MaxBlock::new(Samples::new(256)).unwrap())
//!     .build()?;
//! let (graph, renderer, log) = (parts.graph, parts.renderer, parts.log);
//! # drop((renderer, graph, log));
//! # Ok::<(), tutti_graph::GraphBuildError>(())
//! ```
//!
//! # Writing a node
//!
//! A node is a [`Node`]: its [`prepare`](Node::prepare) states its ports in a [`Declaration`] and
//! returns the [`Processor`] the renderer calls once a block. `prepare` may allocate and fail;
//! [`process`](Processor::process) runs on the audio thread and reads and writes only through its
//! [`Io`].
//!
//! ```
//! use std::f32::consts::TAU;
//! use tutti_graph::{
//!     AudioOutput, ChannelMap, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
//! };
//!
//! /// A sine wave at the frequency it holds, in hertz.
//! struct Sine(f32);
//!
//! struct SineProcessor {
//!     out: AudioOutput,
//!     phase: f32,
//!     step: f32,
//! }
//!
//! impl Node<f32> for Sine {
//!     fn prepare(
//!         &mut self,
//!         cx: &mut PrepareContext<'_>,
//!     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//!         let mut declaration = Declaration::new();
//!         let out = declaration.audio_output(ChannelMap::MONO);
//!         let step = self.0 / cx.config().sample_rate().get() as f32;
//!         Ok((declaration, Box::new(SineProcessor { out, phase: 0.0, step })))
//!     }
//! }
//!
//! impl Processor<f32> for SineProcessor {
//!     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//!         let mut out = io.audio_output(self.out);
//!         for sample in out.plane_mut(0) {
//!             *sample = (self.phase * TAU).sin();
//!             self.phase = (self.phase + self.step).fract();
//!         }
//!     }
//! }
//! ```
//!
//! A processor reads non-scalar state, such as a table, through an `arc_lend::Reader`, which
//! `prepare` builds with [`PrepareContext::reader`]. That names the reader's cell, and
//! [`Graph::reclaim`] then frees the cell's old values:
//!
//! ```
//! use arc_lend::{Publisher, Reader};
//! use tutti_graph::{
//!     AudioOutput, ChannelMap, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
//! };
//!
//! /// The first value of a table the app publishes, on every frame.
//! struct Level(Publisher<Vec<f32>>);
//!
//! struct LevelProcessor {
//!     out: AudioOutput,
//!     table: Reader<Vec<f32>>,
//! }
//!
//! impl Node<f32> for Level {
//!     fn prepare(
//!         &mut self,
//!         cx: &mut PrepareContext<'_>,
//!     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//!         let mut declaration = Declaration::new();
//!         let out = declaration.audio_output(ChannelMap::MONO);
//!         let table = cx.reader(&self.0);
//!         Ok((declaration, Box::new(LevelProcessor { out, table })))
//!     }
//! }
//!
//! impl Processor<f32> for LevelProcessor {
//!     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//!         let level = self.table.lend().first().copied().unwrap_or(0.0);
//!         io.audio_output(self.out).plane_mut(0).fill(level);
//!     }
//! }
//! ```
//!
//! # Wiring, committing and rendering
//!
//! A node is added under a [`NodeKey`] the app chooses, and wired by its ports. Wires into one input
//! sum, in the order of their sources' keys.
//!
//! ```
//! # use std::f32::consts::TAU;
//! # use tutti_graph::{AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor};
//! # struct Sine(f32);
//! # struct SineProcessor { out: AudioOutput, phase: f32, step: f32 }
//! # impl Node<f32> for Sine {
//! #     fn prepare(&mut self, cx: &mut PrepareContext<'_>) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//! #         let mut declaration = Declaration::new();
//! #         let out = declaration.audio_output(ChannelMap::MONO);
//! #         let step = self.0 / cx.config().sample_rate().get() as f32;
//! #         Ok((declaration, Box::new(SineProcessor { out, phase: 0.0, step })))
//! #     }
//! # }
//! # impl Processor<f32> for SineProcessor {
//! #     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//! #         let mut out = io.audio_output(self.out);
//! #         for sample in out.plane_mut(0) {
//! #             *sample = (self.phase * TAU).sin();
//! #             self.phase = (self.phase + self.step).fract();
//! #         }
//! #     }
//! # }
//! use tutti_graph::{ChannelMap, Graph, MaxBlock, NodeKey, Port, Samples, Wire};
//!
//! let parts = Graph::<f32>::builder()
//!     .max_block(MaxBlock::new(Samples::new(64)).unwrap())
//!     .workers(0)
//!     .build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//!
//! // Edits: a sine wave into a mono output.
//! let sine = NodeKey::new(1);
//! let declaration = graph.add(sine, Sine(440.0)).map_err(|error| error.to_string())?;
//! let [out] = declaration.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
//! graph.connect(Wire::audio(Port::new(sine, out), speaker))?;
//!
//! // The edits take effect together at the next block the renderer starts.
//! let ticket = graph.commit()?;
//!
//! // On the audio thread: the renderer lends each output's frames, block by block.
//! let mut heard = Vec::new();
//! renderer.render(Samples::new(64), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
//! assert!(graph.is_running(ticket));
//! assert_eq!(heard.len(), 64);
//! assert!(heard.iter().any(|&sample| sample > 0.5));
//!
//! // Now and then on the control thread: free what the renderer let go of.
//! graph.reclaim();
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Events
//!
//! Events are MIDI 2.0 universal packets ([`Ump`]) with a frame offset in the block ([`Timed`]).
//! Every event output states a rate: at most that many events in any window of
//! [`max_block`](RenderConfig::max_block) frames. A [`FixedRate`] is a source's own; a
//! [`RelativeRate`] follows the node's inputs, for a node that passes events on. The graph sizes
//! every buffer from the rates, and refuses and counts a push past one
//! ([`NodeMetrics::refused_events`]).
//!
//! ```
//! use tutti_graph::{
//!     ChannelMap, Declaration, EventInput, EventOutput, FixedRate, Graph, Io, MaxBlock, Node,
//!     NodeKey, Port, PrepareContext, PrepareError, Processor, Samples, Ump, Wire,
//! };
//!
//! /// A note on at the start of every block.
//! struct Notes;
//!
//! impl Node<f32> for Notes {
//!     fn prepare(
//!         &mut self,
//!         _: &mut PrepareContext<'_>,
//!     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//!         let mut declaration = Declaration::new();
//!         let out = declaration.event_output(FixedRate::new(1).unwrap());
//!         Ok((declaration, Box::new(NotesProcessor(out))))
//!     }
//! }
//!
//! struct NotesProcessor(EventOutput);
//!
//! impl Processor<f32> for NotesProcessor {
//!     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//!         let note_on = Ump::masked([0x2090_3c64, 0, 0, 0]);
//!         let _ = io.event_output(self.0).push_at(Samples::ZERO, note_on);
//!     }
//! }
//!
//! /// A click on every frame an event arrives at.
//! struct Clicks;
//!
//! impl Node<f32> for Clicks {
//!     fn prepare(
//!         &mut self,
//!         _: &mut PrepareContext<'_>,
//!     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
//!         let mut declaration = Declaration::new();
//!         let input = declaration.event_input();
//!         let out = declaration.audio_output(ChannelMap::MONO);
//!         Ok((declaration, Box::new(ClicksProcessor(input, out))))
//!     }
//! }
//!
//! struct ClicksProcessor(EventInput, tutti_graph::AudioOutput);
//!
//! impl Processor<f32> for ClicksProcessor {
//!     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//!         let mut frames = [false; 64];
//!         for event in io.event_input(self.0).iter() {
//!             frames[event.offset.get()] = true;
//!         }
//!         let mut out = io.audio_output(self.1);
//!         for (sample, &click) in out.plane_mut(0).iter_mut().zip(&frames) {
//!             *sample = if click { 1.0 } else { 0.0 };
//!         }
//!     }
//! }
//!
//! let parts = Graph::<f32>::builder()
//!     .max_block(MaxBlock::new(Samples::new(64)).unwrap())
//!     .workers(0)
//!     .build()?;
//! let (mut graph, mut renderer) = (parts.graph, parts.renderer);
//! let notes = graph.add(NodeKey::new(1), Notes).map_err(|error| error.to_string())?;
//! let clicks = graph.add(NodeKey::new(2), Clicks).map_err(|error| error.to_string())?;
//! let [notes_out] = notes.event_outputs().indices()?;
//! let [clicks_in] = clicks.event_inputs().indices()?;
//! let [clicks_out] = clicks.audio_outputs().indices()?;
//! let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
//! graph.connect(Wire::event(
//!     Port::new(NodeKey::new(1), notes_out),
//!     Port::new(NodeKey::new(2), clicks_in),
//! ))?;
//! graph.connect(Wire::audio(Port::new(NodeKey::new(2), clicks_out), speaker))?;
//! graph.commit()?;
//!
//! let mut heard = Vec::new();
//! renderer.render(Samples::new(64), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
//! assert_eq!(heard[0], 1.0);
//! assert!(heard[1..].iter().all(|&sample| sample == 0.0));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Threads
//!
//! [`Graph`] and [`LogDrain`] are `Send + Sync` and stay on control threads; [`Renderer`] is `Send`
//! and goes to the thread that renders. None of the graph's methods waits for the audio thread: a
//! commit made while the last one is not adopted yet is refused ([`CommitError::InFlight`]) and its
//! edits wait for the next. The renderer shares each block with the workers the builder started,
//! and a render is the same, sample for sample, on any number of them. Drop the renderer before the
//! graph: the graph joins its workers, and a worker returns once the renderer is dropped.
//!
//! # Memory
//!
//! Every value, delay line and buffer of a plan lives in one memory the graph owns, which grows as a
//! `Vec` does, under an optional limit ([`GraphBuilder::memory_limit`]); a commit whose plan does not
//! fit is refused by name and the running plan stays. The renderer never frees: it gives back what
//! it replaced, and [`Graph::reclaim`] frees it, with the old values of the `arc_lend` cells the
//! nodes read through ([`PrepareContext::reader`]).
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
mod workers;

pub use builder::{GraphBuildError, GraphBuilder, GraphParts};
pub use graph::{AddError, CommitError, Graph};

pub use tutti_buffers::{Block, ChannelMap, Float, MaxBlock, Planes, PlanesMut};
pub use tutti_events::{Events, PushError, Timed};
pub use tutti_graph_memory::{AllocError, CapacityError, Memory};
pub use tutti_graph_node::{
    Alignment, Arrival, AudioInPlace, AudioInput, AudioInputs, AudioOutput, AudioOutputs,
    Declaration, DeclarationError, EventInPlace, EventInput, EventOutput, EventWriter, FixedRate,
    Io, Node, OutputFrame, OutputRate, PrepareContext, PrepareError, Processor, Rate, RelativeRate,
    RenderConfig, RenderMode, RingTooLarge,
};
pub use tutti_graph_plan::CompileError;
pub use tutti_graph_render::{BuildError, LogDrain, Metrics, NodeMetrics, Renderer};
pub use tutti_graph_spec::{EditError, NodeKey, Port, Signal, VerifyError, Wire};
pub use tutti_rt_seqlock::Generation;
pub use tutti_ump::Ump;
pub use tutti_units::{Frame, Latency, SampleRate, Samples, Seconds};

/// The ends a wire joins and the lists of a node's ports.
///
/// A node's ports are the concrete kinds at the crate root ([`AudioInput`], [`AudioOutput`],
/// [`AudioInPlace`], [`EventInput`], [`EventOutput`], [`EventInPlace`]). A wire runs from a source end to a
/// sink end: an output or the output side of an in-place port, to an input or the input side of an
/// in-place port.
pub mod port {
    pub use tutti_graph_node::{
        AudioSink, AudioSource, EventSink, EventSource, MAX_PORTS_PER_KIND, PortIndex, PortKind,
        Ports, TooManyPorts, WrongPortCount,
    };
}

/// The graph as data: what [`Graph::topology`] returns, and the timing and
/// rates it computes.
pub mod topology {
    pub use tutti_graph_spec::{
        DrainingWire, EventRates, GenerationRange, Lifetimes, Site, Timing, Topology,
    };
}

/// The records nodes log, which a [`LogDrain`] hands to the app.
pub mod log {
    pub use tutti_rt_log::{Level, LevelFilter, Lost, Record, Value};
}

/// The pool of worker threads, for an app that starts the workers itself
/// ([`GraphBuilder::spawn_handler`]).
pub mod pool {
    pub use tutti_graph_pool::{ThreadBuilder, ThreadPoolBuildError};
}

// The graph is a resource a control thread owns and others read, as an ECS world holds one.
const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<Graph<f32>>();
    send_sync::<LogDrain>();
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
