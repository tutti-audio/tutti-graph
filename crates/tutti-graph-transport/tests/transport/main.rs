//! What a program does to a transport and what a node reads of it, its place on a grid, a lock to
//! the song, and the latency of a changed graph.
#![cfg(not(loom))]

mod commit;
mod host;
mod latency_model;
mod song_lock;
mod transport;
mod transport_publisher;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;
