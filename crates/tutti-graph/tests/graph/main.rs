//! The graph's tests through the public API: commits, the memory, draining wires, the log, silence
//! and idling, in-place ports, random graphs and the figures of whole graphs. The binary installs
//! `AllocGate` behind `alloc_hook`, so an allocation or a free inside an `assert_no_alloc` closure
//! aborts.

#[path = "../../../tutti-graph-node/tests/support/alloc_gate.rs"]
mod alloc_gate;
mod alloc_hook;

#[global_allocator]
static ALLOC: alloc_hook::HookedAllocator = alloc_hook::HookedAllocator;

mod commit;
mod concurrent;
mod config;
mod connect;
mod continuity;
mod draining;
mod figures;
mod final_call;
mod follows;
mod in_place;
mod interrupts;
mod interrupts_model;
mod log;
mod memory;
mod nodes;
mod numeric;
mod output_delays;
mod prepare;
mod random;
mod rates;
mod readiness;
mod release;
mod replace;
mod report;
mod rest;
mod rig;
mod running;
mod silence;
mod transaction;
mod work;
