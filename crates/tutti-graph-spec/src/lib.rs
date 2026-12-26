//! Describe an audio graph as data: its nodes, its outputs and the cables between them.
//!
//! An *audio graph* is boxes (*nodes*) joined by cables (*wires*), computed a block of samples at a
//! time. This crate holds the description of one, and checks the plan that says how to compute it.
//!
//! To build and play a graph, use [`tutti-graph`], which wraps these types. Use this crate alone to
//! inspect a graph, or to write a compiler or a renderer.
//!
//! [`tutti-graph`]: https://github.com/tutti-audio/tutti-graph/tree/main/crates/tutti-graph
//!
//! # Examples
//!
//! A sine wave into a gain, and the gain into a stereo output. Each node is described by the
//! [`Declaration`](tutti_graph_node::Declaration) that lists its ports:
//!
//! ```
//! use tutti_graph_spec::tutti_buffers::ChannelMap;
//! use tutti_graph_spec::tutti_graph_node::Declaration;
//! use tutti_graph_spec::{EditError, NodeKey, Port, Topology, Wire};
//!
//! let mut sine = Declaration::new();
//! let sine_out = sine.audio_output(ChannelMap::STEREO);
//! let mut gain = Declaration::new();
//! let gain_in = gain.audio_input(ChannelMap::STEREO);
//! let gain_out = gain.audio_output(ChannelMap::STEREO);
//!
//! // You choose the keys. Outputs share them with the nodes.
//! let (sine_key, gain_key, speaker) = (NodeKey::new(1), NodeKey::new(2), NodeKey::new(3));
//! let mut graph = Topology::new();
//! graph.add_node(sine_key, sine)?;
//! graph.add_node(gain_key, gain)?;
//! let speaker_in = graph.add_output(speaker, ChannelMap::STEREO)?;
//!
//! graph.connect(Wire::audio(Port::new(sine_key, sine_out), Port::new(gain_key, gain_in)))?;
//! graph.connect(Wire::audio(Port::new(gain_key, gain_out), speaker_in))?;
//! assert_eq!(graph.topological_order(), [sine_key, gain_key, speaker]);
//!
//! // A wire back would make a loop. It is refused, and the graph is unchanged.
//! let back = Wire::audio(Port::new(gain_key, gain_out), Port::new(gain_key, gain_in));
//! assert_eq!(graph.connect(back), Err(EditError::Cycle(back)));
//! assert_eq!(graph.wires().count(), 2);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Lining up paths
//!
//! A node can have *latency*: its output comes out some frames late. A *frame* is one time step, a
//! sample for each channel. When two paths meet, the faster one has to wait. See
//! [`Topology::timing`] for how much.
//!
//! # From a description to a plan
//!
//! A compiler turns a [`Topology`] into a [`Draft`]: what one block does, in which tasks, and
//! where each result is stored. [`Plan::verify`] checks the draft and makes a [`Plan`].
//!
//! A plan is the only thing a renderer runs, and `verify` is the only way to make one. So a
//! renderer computes what the wires say, and the same on any number of threads.
//!
//! # Which type do you need?
//!
//! - To describe a graph: [`Topology`], with [`NodeKey`], [`Port`] and [`Wire`]. A refused edit is
//!   an [`EditError`].
//! - To ask when sound arrives: [`Timing`]. To ask how many events: [`EventRates`].
//! - To say which event wires are older than this compile: [`Lifetimes`].
//! - To write a compiler: [`Program`], [`TaskGraph`] and [`Storage`], checked by [`Plan::verify`].
//!   A rejected draft is a [`VerifyError`].
//! - For a compiler's tables: [`BitMatrix`] and [`DisjointSets`].
//!
//! # Re-exports
//!
//! The crates whose types appear here are re-exported: [`tutti_graph_node`], [`tutti_buffers`],
//! [`tutti_units`] and [`tutti_rt_seqlock`].
//!
//! # Crate features
//!
//! The crate has no features. It needs `std` and a target with 64-bit atomics. It does no I/O,
//! starts no thread and has no `unsafe` code.
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-graph-spec needs native 64-bit atomics: it describes a graph whose edits other \
     threads wait on. There is no pure form of the graph: call the processors of \
     tutti-dsp on tutti-buffers views."
);

mod bit_matrix;
mod disjoint_sets;
mod lifetime;
mod plan;
mod program;
mod rates;
mod signal;
mod taskgraph;
mod timing;
mod topology;
mod verify;
mod wire;

pub use bit_matrix::{BitMatrix, BitRow};
pub use disjoint_sets::DisjointSets;
pub use lifetime::{DrainingWire, GenerationRange, Lifetimes};
pub use plan::{Draft, Plan, Storage, ValueLayout};
pub use program::{
    Delay, DelayLine, DelayLines, GraphOutput, InPlace, Input, NodeCall, Operation, PortValues,
    Program, Sum, ValueCopy, ValueId, ValueSizes,
};
pub use rates::EventRates;
pub use signal::{AudioLineSource, AudioSignal, EventSignal, Signal, SignalKind};
pub use taskgraph::{OperationId, Priority, Task, TaskGraph, TaskGraphBuilder, TaskHandle, TaskId};
pub use timing::{Site, Timing};
pub use topology::{EditError, Topology};
pub use verify::{AnyLineSource, AnyValueId, Reading, VerifyError};
pub use wire::{NodeKey, Port, Wire};

// The crates whose types and traits appear in the signatures above.
/// The channel counts and layouts.
pub use tutti_buffers;
/// The declarations and ports of the nodes.
pub use tutti_graph_node;
/// The `Generation` of a commit.
pub use tutti_rt_seqlock;
/// The units, such as `Samples` and `Latency`.
pub use tutti_units;

// A topology and its plan are made on one thread and handed to others.
const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<Topology>();
    send_sync::<Draft>();
    send_sync::<Plan>();
    send_sync::<EditError>();
    send_sync::<VerifyError>();
};

// The README's examples are compiled as tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
