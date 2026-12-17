//! The audio half of the node crate runs without allocating. The binary installs `AllocDisabler`,
//! so an allocation or a free inside an `assert_no_alloc` closure aborts.

use assert_no_alloc::AllocDisabler;

#[global_allocator]
static ALLOC: AllocDisabler = AllocDisabler;

mod process;
