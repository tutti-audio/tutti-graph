#![doc = include_str!("../README.md")]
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

mod instance;
mod line;
mod log;
mod node;
mod release;
mod renderer;
mod run;
mod value;

pub use instance::{BuildError, Instance};
pub use line::LineStorage;
pub use log::LogDrain;
pub use node::{NodeHandle, NodeMetrics, NodeState};
pub use release::{Release, ReleaseQueue, ReleaseSource};
pub use renderer::{Control, Metrics, Renderer};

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
