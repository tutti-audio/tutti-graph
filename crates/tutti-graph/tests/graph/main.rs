//! The graph's tests: commits, the memory, the rate floors, the log and the prototype's figures,
//! through the public API. The binary installs `AllocDisabler`, so an allocation or a free inside an
//! `assert_no_alloc` closure aborts.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod commit;
mod concurrent;
mod figures;
mod floors;
mod in_place;
mod log;
mod memory;
mod nodes;
mod random;
mod rates;
mod rig;
mod silence;
