//! Play, stop and move through a song, and let the nodes of an audio graph follow it.
//!
//! An audio graph is made of *nodes* joined by wires. A node makes or changes sound. A *transport*
//! is the play head of a song: whether it plays, where it is and how fast the beats go. A node such
//! as a metronome or a delay timed in beats needs it on the audio thread, and your program changes
//! it from another.
//!
//! # Which type do you need?
//!
//! - [`TransportPublisher`]: your program moves the song.
//! - [`HostTransportWriter`]: a plugin host moves the song.
//! - [`TransportSource`]: either of the two, as what a node is given.
//! - [`SyncedTransport`]: the transport as a node's processor reads it.
//! - [`tempo_sync`]: the position of a wave or sweep that is either free or locked to the song.
//! - [`SongLock`]: keep a position locked to the song across jumps.
//!
//! [`TransportPublisher`] has a first example.
//!
//! The crate needs the standard library and 64-bit atomics.
//!
//! # Types from other crates
//!
//! The crates whose types this one takes and gives are re-exported at its root, such as
//! [`tutti_timeline`]. Use them from there, and you need not add them to your `Cargo.toml` at a
//! matching version.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-graph-transport needs native 64-bit atomics: the transport it shares with the nodes \
     of a graph crosses threads."
);

mod graphs;
mod song_lock;
mod synced_transport;
pub mod tempo_sync;
mod transport_publisher;
mod transport_source;

pub use song_lock::{SongLock, transport_runs_evenly};
pub use synced_transport::{
    SyncedTransport, TransportRateError, TransportReadings, transport_grid_cycles,
    transport_grid_position,
};
pub use transport_publisher::TransportPublisher;
pub use transport_source::{HostTransportWriter, TransportSource};
/// The controls of a node, whose [`GridCell`](tutti_graph_controls::GridCell) the positions of
/// [`tempo_sync`] are read on, re-exported.
pub use tutti_graph_controls;
/// The node side of the audio graph: the `Node` trait and what a node is prepared with,
/// re-exported.
pub use tutti_graph_node;
/// The parameter values behind the knobs of a node, re-exported.
pub use tutti_param;
/// The counters the audio thread writes and your program reads, re-exported.
pub use tutti_rt_metrics;
/// The `Generation` that tells whether a change has reached the audio thread, re-exported.
pub use tutti_rt_seqlock;
/// The crate that describes a song's transport: tempo, meter and play position.
pub use tutti_timeline;
/// The units, such as hertz or samples, of the values this crate takes and gives, re-exported.
pub use tutti_units;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
