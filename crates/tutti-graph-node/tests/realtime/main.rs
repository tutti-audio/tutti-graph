//! The audio half of the node crate runs without allocating. The binary installs `AllocGate`,
//! so an allocation or a free inside an `assert_no_alloc` closure aborts.

#[path = "../support/alloc_gate.rs"]
mod alloc_gate;

#[global_allocator]
static ALLOC: alloc_gate::AllocGate = alloc_gate::AllocGate;

mod process;
