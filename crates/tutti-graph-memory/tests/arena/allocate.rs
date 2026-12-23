//! Property 2: allocation refuses by name, and `allocate_all` takes every range or none.

use std::alloc::Layout;
use tutti_graph_memory::{AllocError, MAX_ALLOCATIONS, UNIT};

#[test]
fn a_range_longer_than_any_free_one_is_refused_with_the_longest_there_is() {
    let mut arena = crate::arena(8);
    let allocation = crate::allocate_units(&mut arena, 6);
    let largest = arena.largest_free();
    assert_eq!(
        arena.allocate(crate::unit_layout(4)).unwrap_err(),
        AllocError::NoRoom {
            requested: 4 * UNIT,
            largest_free: largest,
        }
    );
    assert!(largest < 4 * UNIT);
    arena.free(allocation).unwrap();
}

#[test]
fn an_alignment_past_a_unit_is_refused_by_name() {
    let mut arena = crate::arena(8);
    let wide = Layout::from_size_align(UNIT, 2 * UNIT).unwrap();
    assert_eq!(
        arena.allocate(wide).unwrap_err(),
        AllocError::Alignment { align: 2 * UNIT }
    );
    // A unit's alignment is given.
    let aligned = Layout::from_size_align(UNIT, UNIT).unwrap();
    let allocation = arena.allocate(aligned).unwrap();
    arena.free(allocation).unwrap();
}

#[test]
fn a_size_is_rounded_up_to_whole_units_and_a_zero_size_takes_one() {
    let mut arena = crate::arena(8);
    let one_byte = arena.allocate(Layout::new::<u8>()).unwrap();
    assert_eq!(one_byte.len(), UNIT);
    let nothing = arena.allocate(Layout::new::<()>()).unwrap();
    assert_eq!(nothing.len(), UNIT);
    let over = arena
        .allocate(Layout::array::<u8>(UNIT + 1).unwrap())
        .unwrap();
    assert_eq!(over.len(), 2 * UNIT);
    for allocation in [one_byte, nothing, over] {
        arena.free(allocation).unwrap();
    }
}

#[test]
fn past_the_most_allocations_one_more_is_refused_by_name() {
    let mut arena = crate::arena(MAX_ALLOCATIONS as usize + 1);
    let allocations: Vec<_> = (0..MAX_ALLOCATIONS)
        .map(|_| crate::allocate_units(&mut arena, 1))
        .collect();
    assert_eq!(
        arena.allocate(crate::unit_layout(1)).unwrap_err(),
        AllocError::TooManyAllocations {
            max: MAX_ALLOCATIONS
        }
    );
    for allocation in allocations {
        arena.free(allocation).unwrap();
    }
    // Freed, the slots are there again.
    let allocation = crate::allocate_units(&mut arena, 1);
    arena.free(allocation).unwrap();
}

#[test]
fn allocate_all_gives_every_range_in_order() {
    let mut arena = crate::arena(8);
    let taken = arena
        .allocate_all([
            crate::unit_layout(1),
            crate::unit_layout(3),
            crate::unit_layout(2),
        ])
        .unwrap();
    let lens: Vec<usize> = taken.iter().map(|allocation| allocation.len()).collect();
    assert_eq!(lens, [UNIT, 3 * UNIT, 2 * UNIT]);
    assert_eq!(arena.allocated(), 6 * UNIT);
    for allocation in taken {
        arena.free(allocation).unwrap();
    }
}

#[test]
fn allocate_all_that_is_refused_leaves_the_arena_as_it_found_it() {
    let mut arena = crate::arena(8);
    let allocation = crate::allocate_units(&mut arena, 2);
    let (allocated, largest) = (arena.allocated(), arena.largest_free());
    let error = arena
        .allocate_all([
            crate::unit_layout(2),
            crate::unit_layout(2),
            crate::unit_layout(4),
        ])
        .unwrap_err();
    assert!(matches!(error, AllocError::NoRoom { .. }), "{error}");
    assert_eq!(
        (arena.allocated(), arena.largest_free()),
        (allocated, largest)
    );
    // The ranges it took and gave back are free: all six remaining units are one range again.
    let rest = crate::allocate_units(&mut arena, 6);
    arena.free(rest).unwrap();
    arena.free(allocation).unwrap();
}

/// The most allocations with half of them beside a free hole that no later allocation fits: the
/// bookkeeping then keeps a node for each live range and each hole, and the refusal past the most
/// is still by name.
#[test]
fn past_the_most_allocations_among_holes_one_more_is_refused_by_name() {
    let most = MAX_ALLOCATIONS as usize;
    let mut arena = crate::arena(3 * most + 4);
    let mut allocations = Vec::with_capacity(most);
    let mut spacers = Vec::with_capacity(most / 2);
    for _ in 0..most / 2 {
        allocations.push(crate::allocate_units(&mut arena, 2));
        spacers.push(crate::allocate_units(&mut arena, 1));
    }
    for spacer in spacers {
        arena.free(spacer).unwrap();
    }
    // One-unit holes between the kept ranges, which two-unit ranges do not fit.
    while allocations.len() < most {
        allocations.push(crate::allocate_units(&mut arena, 2));
    }
    assert_eq!(arena.allocated(), 2 * most * UNIT);
    for size in [1, 2] {
        assert_eq!(
            arena.allocate(crate::unit_layout(size)).unwrap_err(),
            AllocError::TooManyAllocations {
                max: MAX_ALLOCATIONS
            }
        );
    }
    // The readings still see the free memory.
    assert!(arena.largest_free() >= 4 * UNIT);
    for allocation in allocations {
        arena.free(allocation).unwrap();
    }
    // Every range is back as one: the longest it can give is the capacity rounded down to its bin.
    assert_eq!(arena.allocated(), 0);
    assert!(arena.largest_free() > arena.capacity() * 7 / 8);
    let largest = arena.largest_free() / UNIT;
    let all = crate::allocate_units(&mut arena, largest);
    arena.free(all).unwrap();
}
