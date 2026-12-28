//! The audio-thread half of an audio graph: it plays a graph that was prepared on another thread.
//!
//! An audio graph is nodes (which make or change sound) joined by wires. This crate takes a graph
//! that has been turned into a plan of work and computes it block by block, over a pool of threads.
//! A *block* is a short run of samples, and the audio thread that computes it must never wait.
//!
//! Most programs use
//! [`tutti-graph`](https://github.com/tutti-audio/tutti-graph/tree/main/crates/tutti-graph), which
//! does all of the steps below for you. Use this crate to drive the renderer yourself.
//!
//! # Quick start
//!
//! One node, compiled, sent to a [`Renderer`] and rendered in memory:
//!
//! ```
//! use std::collections::BTreeMap;
//! use tutti_graph_render::tutti_buffers::{ChannelMap, MaxBlock};
//! use tutti_graph_render::tutti_graph_memory::Memory;
//! use tutti_graph_render::tutti_graph_node::{
//!     AudioOutput, Declaration, Io, Processor, RenderConfig, RenderMode,
//! };
//! use tutti_graph_plan::{Weights, compile};
//! use tutti_graph_render::tutti_graph_pool::ThreadPoolBuilder;
//! use tutti_graph_render::{Instance, LineStorage, NodeState, Renderer};
//! use tutti_graph_render::tutti_graph_spec::{Lifetimes, NodeKey, Port, Topology, Wire};
//! use tutti_graph_render::tutti_rt_seqlock::Generation;
//! use tutti_graph_render::tutti_units::Samples;
//!
//! /// Writes `1.0` to its one output.
//! struct Ones(AudioOutput);
//!
//! impl Processor<f32> for Ones {
//!     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
//!         for plane in io.audio_output(self.0).iter_mut() {
//!             plane.fill(1.0);
//!         }
//!     }
//! }
//!
//! // Describe the graph: a source wired to an output.
//! let mut topology = Topology::new();
//! let mut source = Declaration::new();
//! let out = source.audio_output(ChannelMap::MONO);
//! topology.add_node(NodeKey::new(1), source.clone())?;
//! let sink = topology.add_output(NodeKey::new(2), ChannelMap::MONO)?;
//! topology.connect(Wire::audio(Port::new(NodeKey::new(1), out), sink))?;
//!
//! let (state, _metrics) = NodeState::new(Box::new(Ones(out)), &source);
//! let nodes = BTreeMap::from([(NodeKey::new(1), state.into_handle())]);
//!
//! // The renderer, its control end and its log. A pool with no worker renders on one thread.
//! let config = RenderConfig::new(
//!     RenderConfig::DEFAULT_SAMPLE_RATE,
//!     MaxBlock::new(Samples::new(64)).expect("not zero"),
//!     RenderMode::Realtime,
//! );
//! let pool = ThreadPoolBuilder::new().build()?;
//! let (mut renderer, mut control, _log) = Renderer::new(pool, config, 64);
//!
//! // Compile the graph, make it ready to run, and send it.
//! let (mut memory, mut lines) = (Memory::new(), LineStorage::new());
//! let plan = compile(&topology, &Lifetimes::new(), &Weights::default())?;
//! let ticket = Generation::new(1);
//! let instance = Instance::new(plan, &control, &nodes, &mut lines, &mut memory, ticket)?;
//! assert!(control.send(Box::new(instance)).is_ok());
//!
//! // The audio side.
//! let mut heard = Vec::new();
//! renderer.render(Samples::new(64), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
//! assert_eq!(heard, [1.0; 64]);
//! assert_eq!(control.metrics().running().generation, ticket);
//!
//! // Dropping the renderer gives every instance back, to free on this side.
//! drop(renderer);
//! while let Some(instance) = control.take_back() {
//!     assert!(instance.free(&mut memory).is_ok());
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # What do you want to do?
//!
//! - **Play a graph.** [`Renderer::render`] computes blocks on the audio thread.
//! - **Prepare one.** [`Instance::new`] gives a plan its memory, on an ordinary thread.
//! - **Send it, and get the old one back.** [`Control::send`] and [`Control::take_back`].
//! - **Keep a node's state.** [`NodeState`] holds its processor across every change of the graph.
//! - **Keep delayed sound across a change.** [`LineStorage`].
//! - **See what happened.** [`Metrics`], [`NodeMetrics`] and the [`LogDrain`].
//!
//! # Re-exports
//!
//! The crates whose types appear here are re-exported, such as [`tutti_graph_node`] for
//! `Processor` and [`tutti_graph_spec`] for `Plan`. The compiler, `tutti-graph-plan`, is not one
//! of them: add it to make a plan.
//!
//! # Crate features
//!
//! None. The crate needs the standard library and native 64-bit atomics, and has no `unsafe` code.
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
// The audio path has no panic of its own: a node may panic and its fuse catches that. What a
// verified plan guarantees is checked once on the control side, where `Instance::new` resolves it.
#![cfg_attr(
    not(test),
    deny(
        clippy::panic,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing
    )
)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-graph-render needs native 64-bit atomics: it renders a graph and counts what \
     the audio thread did. There is no pure form of the graph: call the processors of \
     tutti-dsp on tutti-buffers views."
);

mod instance;
mod line;
mod log;
mod node;
mod release;
mod renderer;
mod run;
mod value;

pub use instance::{BuildError, Instance};
pub use line::{LineSnapshot, LineStorage};
pub use log::LogDrain;
pub use node::{NodeHandle, NodeMetrics, NodeState};
pub use release::{Release, ReleaseQueue, ReleaseSource};
pub use renderer::{Control, Metrics, Renderer};

// The crates whose types and traits appear in the signatures above.
/// The views of audio, and `Float`.
pub use tutti_buffers;
/// The `Memory` an [`Instance`] lives in.
pub use tutti_graph_memory;
/// What a node implements, such as `Processor`.
pub use tutti_graph_node;
/// The `ThreadPool` a [`Renderer`] shares its work with.
pub use tutti_graph_pool;
/// The `Plan` an [`Instance`] is made from, and the keys of the nodes.
pub use tutti_graph_spec;
/// The records a [`LogDrain`] hands you.
pub use tutti_rt_log;
/// The `Generation` of a commit.
pub use tutti_rt_seqlock;
/// The units, such as `Samples` and `Seconds`.
pub use tutti_units;

// An instance is built on the control side and sent to the audio thread, and the metrics and the
// log are read on any thread.
const _: () = {
    const fn send<T: Send>() {}
    const fn send_sync<T: Send + Sync>() {}
    send::<Instance<f32>>();
    send::<LineStorage<f32>>();
    send::<Renderer<f32>>();
    send::<Control<f32>>();
    send_sync::<LogDrain>();
    send_sync::<Metrics>();
    send_sync::<NodeMetrics>();
};

// The README's example, compiled as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
