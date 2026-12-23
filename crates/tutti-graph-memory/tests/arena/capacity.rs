//! Property 1: the capacity is fixed, whole units, at most `u32::MAX` of them.

use tutti_graph_memory::{Arena, CapacityError, UNIT};

#[test]
fn the_capacity_is_rounded_up_to_whole_units() {
    assert_eq!(Arena::with_capacity(1).unwrap().capacity(), UNIT);
    assert_eq!(Arena::with_capacity(UNIT).unwrap().capacity(), UNIT);
    assert_eq!(Arena::with_capacity(UNIT + 1).unwrap().capacity(), 2 * UNIT);
}

#[test]
fn an_arena_of_no_bytes_holds_nothing_and_refuses_every_allocation() {
    let mut arena = Arena::with_capacity(0).unwrap();
    assert_eq!(arena.capacity(), 0);
    assert!(arena.allocate(crate::unit_layout(1)).is_err());
}

#[test]
fn a_capacity_past_u32_max_units_is_refused_by_name() {
    // Only a target with a `usize` wider than 32 bits can ask for it.
    let Some(capacity) = (u32::MAX as usize)
        .checked_add(1)
        .and_then(|units| units.checked_mul(UNIT))
    else {
        return;
    };
    assert_eq!(
        Arena::with_capacity(capacity).unwrap_err(),
        CapacityError::TooLarge { capacity }
    );
}

#[test]
fn the_arena_never_grows_past_its_capacity() {
    let mut arena = crate::arena(4);
    let allocations: Vec<_> = (0..4)
        .map(|_| crate::allocate_units(&mut arena, 1))
        .collect();
    assert!(arena.allocate(crate::unit_layout(1)).is_err());
    assert_eq!(arena.capacity(), 4 * UNIT);
    for allocation in allocations {
        arena.free(allocation).unwrap();
    }
}

/// On a 32-bit target `usize::MAX` is under `u32::MAX` units, and rounded up to a whole unit it
/// passes what a `usize` counts; on a 64-bit one it is past `u32::MAX` units.
#[test]
fn a_capacity_that_rounds_up_past_usize_is_refused_by_name() {
    assert_eq!(
        Arena::with_capacity(usize::MAX).unwrap_err(),
        CapacityError::TooLarge {
            capacity: usize::MAX
        }
    );
}

/// An arena's bookkeeping grows with its units: a small arena still takes one allocation for each
/// unit, in any order of frees and allocations.
#[test]
fn a_small_arena_takes_an_allocation_for_every_unit() {
    for n in 1..=40 {
        let mut arena = super::arena(n);
        let mut allocations: Vec<_> = (0..n)
            .map(|_| super::allocate_units(&mut arena, 1))
            .collect();
        // Free every other one, leaving the most separate free ranges, then fill them again.
        let mut kept = Vec::new();
        for (i, allocation) in allocations.drain(..).enumerate() {
            if i % 2 == 0 {
                arena.free(allocation).unwrap();
            } else {
                kept.push(allocation);
            }
        }
        while kept.len() < n {
            kept.push(super::allocate_units(&mut arena, 1));
        }
        assert_eq!(arena.allocated(), arena.capacity(), "{n} units");
    }
}
