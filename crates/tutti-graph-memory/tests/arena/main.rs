//! The properties of an arena and a memory, one module each, as the crate documentation states them.

// The claim table's atomics are loom's under `--cfg loom` and work only inside a model, so the
// loom build runs the models in `src/claims.rs` alone.
#![cfg(not(loom))]

mod allocate;
mod buffer;
mod capacity;
mod free;
mod memory;
mod readings;
mod shared;
mod zeroed;

use std::alloc::Layout;
use tutti_graph_memory::{Allocation, Arena, UNIT};

/// An arena of `units` units.
fn arena(units: usize) -> Arena {
    Arena::with_capacity(units * UNIT).unwrap()
}

/// A layout of `units` whole units.
fn unit_layout(units: usize) -> Layout {
    Layout::from_size_align(units * UNIT, 1).unwrap()
}

/// An allocation of `n` units from `arena`.
fn allocate_units(arena: &mut Arena, n: usize) -> Allocation {
    arena.allocate(unit_layout(n)).unwrap()
}
