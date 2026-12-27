//! The interface of the node crate: the declaration, the port indices, the output frame and the
//! views, checked through the public API and the rig of the `testing` module.

use tutti_buffers::MaxBlock;
use tutti_graph_node::{RenderConfig, RenderMode};
use tutti_units::Samples;

mod api;
mod declaration;
mod events;
mod final_call;
mod in_place;
mod indices;
mod prepare;
mod rate_carry;
mod rate_push;
mod rates;
mod rest;
mod running;
mod silence;
mod time;
mod views;

/// The config of every test: 48 kHz, blocks of at most 64 frames.
fn config(mode: RenderMode) -> RenderConfig {
    RenderConfig::new(
        RenderConfig::DEFAULT_SAMPLE_RATE,
        MaxBlock::new(Samples::new(64)).unwrap(),
        mode,
    )
}
