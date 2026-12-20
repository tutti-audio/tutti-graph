//! The renderer over compiled plans. The binary installs `AllocDisabler`, so an allocation or a free
//! inside an `assert_no_alloc` closure aborts.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod calls;
mod carry;
mod events;
mod in_place;
mod lines;
mod memory;
mod realtime;
mod rig;
mod schedule;
mod sums;
