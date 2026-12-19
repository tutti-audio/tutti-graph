//! The interface of the node crate: the declaration, the port indices, the output frame and the
//! views, checked through the public API and the rig of the `testing` module.

use tutti_buffers::MaxBlock;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_units::{SampleRate, Samples};

mod api;
mod declaration;
mod events;
mod in_place;
mod indices;
mod rate_carry;
mod rate_push;
mod rates;
mod silence;
mod time;
mod views;

/// The config of every test: 48 kHz, blocks of at most 64 frames.
fn config(mode: RenderMode) -> RenderConfig {
    RenderConfig::new(
        SampleRate::HZ_48000,
        MaxBlock::new(Samples::new(64)).unwrap(),
    )
    .mode(mode)
}
