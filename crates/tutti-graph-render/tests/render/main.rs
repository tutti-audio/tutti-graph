//! The renderer over compiled plans. The binary installs `AllocGate`, so an allocation or a free
//! inside an `assert_no_alloc` closure aborts.

#[path = "../../../tutti-graph-node/tests/support/alloc_gate.rs"]
mod alloc_gate;

#[global_allocator]
static ALLOC: alloc_gate::AllocGate = alloc_gate::AllocGate;

mod calls;
mod carry;
mod events;
mod in_place;
mod lines;
mod memory;
mod panic_under_gate;
mod realtime;
mod rig;
mod schedule;
mod sums;
