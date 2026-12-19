//! The atomics of the claim table: std's, or loom's under `--cfg loom`, so the models run the
//! shipped code.

#[cfg(loom)]
pub(crate) use loom::sync::atomic::{AtomicU32, Ordering};
#[cfg(not(loom))]
pub(crate) use std::sync::atomic::{AtomicU32, Ordering};
