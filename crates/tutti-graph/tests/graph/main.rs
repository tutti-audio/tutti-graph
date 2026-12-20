//! The graph's tests through the public API: commits, the memory, draining wires, the log, silence and idling, in-place
//! ports, random graphs and the figures of whole graphs. The binary installs `AllocDisabler`, so an allocation or a
//! free inside an `assert_no_alloc` closure aborts.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod commit;
mod concurrent;
mod config;
mod draining;
mod figures;
mod in_place;
mod log;
mod memory;
mod nodes;
mod numeric;
mod random;
mod rates;
mod rig;
mod silence;
