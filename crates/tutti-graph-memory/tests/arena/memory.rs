//! A memory: a set of arenas that grows.

use super::unit_layout;
use std::alloc::Layout;
use tutti_graph_memory::{AllocError, MAX_ALLOCATIONS, Memory, UNIT};

#[test]
fn a_new_memory_holds_nothing_until_its_first_allocation() {
    let mut memory = Memory::new();
    assert_eq!(
        (
            memory.capacity(),
            memory.arena_count(),
            memory.largest_free()
        ),
        (0, 0, 0)
    );
    let allocation = memory.allocate(unit_layout(3)).unwrap();
    assert_eq!(memory.arena_count(), 1);
    assert_eq!(memory.allocated(), 3 * UNIT);
    let buffer = allocation.into_buffer::<u8>(3 * UNIT).unwrap();
    assert!(
        buffer.as_slice().iter().all(|&b| b == 0),
        "a grown range is zeroed"
    );
}

#[test]
fn each_new_arena_is_at_least_as_large_as_all_the_others_together() {
    let mut memory = Memory::new();
    let mut allocations = Vec::new();
    for _ in 0..200 {
        let before = (memory.arena_count(), memory.capacity());
        allocations.push(memory.allocate(unit_layout(100)).unwrap());
        if memory.arena_count() > before.0 {
            let added = memory.capacity() - before.1;
            assert!(
                added >= before.1,
                "an arena of {added} bytes after {}",
                before.1
            );
        }
    }
    // 20000 units in arenas that at least double: no more than about log2 of it.
    assert!(
        memory.arena_count() <= 16,
        "{} arenas",
        memory.arena_count()
    );
    assert_eq!(memory.allocated(), 200 * 100 * UNIT);
}

#[test]
fn a_free_range_in_an_arena_is_used_before_the_memory_grows() {
    let mut memory = Memory::with_capacity(8 * UNIT).unwrap();
    let first = memory.allocate(unit_layout(8)).unwrap();
    let second = memory.allocate(unit_layout(8)).unwrap();
    assert_eq!(memory.arena_count(), 2);
    memory.free(first).unwrap();
    let capacity = memory.capacity();
    let third = memory.allocate(unit_layout(8)).unwrap();
    assert_eq!(
        memory.capacity(),
        capacity,
        "the freed range was taken, nothing grew"
    );
    memory.free(second).unwrap();
    memory.free(third).unwrap();
    assert_eq!(memory.allocated(), 0);
}

#[test]
fn a_limit_refuses_growth_past_it_by_name_and_changes_nothing() {
    let mut memory = Memory::new();
    memory.set_limit(Some(16 * UNIT));
    let _filled = memory.allocate(unit_layout(16)).unwrap();
    let capacity = memory.capacity();
    assert!(matches!(
        memory.allocate(unit_layout(1)),
        Err(AllocError::NoRoom { requested, .. }) if requested == UNIT
    ));
    assert_eq!(memory.capacity(), capacity);
    // Lifted, it grows again.
    memory.set_limit(None);
    assert!(memory.allocate(unit_layout(1)).is_ok());
    assert_eq!(memory.limit(), None);
}

#[test]
fn a_limit_gives_its_last_bytes_to_a_range_that_fits_them() {
    // 17 units is not a bin: past 16 the bins step by 2, so its bin is 18. A limit of 18 takes an
    // arena of 18, with a unit spare; a limit of 17 holds no arena that gives 17.
    let mut memory = Memory::new();
    memory.set_limit(Some(18 * UNIT));
    let _filled = memory.allocate(unit_layout(17)).unwrap();
    assert!(
        memory.allocate(unit_layout(1)).is_ok(),
        "the arena of 18 has a unit spare"
    );
    let mut tight = Memory::new();
    tight.set_limit(Some(17 * UNIT));
    assert!(
        matches!(
            tight.allocate(unit_layout(17)),
            Err(AllocError::NoRoom { .. })
        ),
        "17 units need an arena of their bin, 18"
    );
    assert_eq!(tight.capacity(), 0);
}

#[test]
fn a_limit_below_the_capacity_takes_nothing_away() {
    let mut memory = Memory::with_capacity(64 * UNIT).unwrap();
    memory.set_limit(Some(UNIT));
    assert_eq!(memory.capacity(), 64 * UNIT);
    assert!(memory.allocate(unit_layout(32)).is_ok());
}

#[test]
fn a_refused_allocate_all_frees_what_it_took() {
    let mut memory = Memory::new();
    memory.set_limit(Some(32 * UNIT));
    let refused = memory.allocate_all([unit_layout(8), unit_layout(8), unit_layout(64)]);
    assert!(matches!(refused, Err(AllocError::NoRoom { .. })));
    assert_eq!(memory.allocated(), 0);
    let taken = memory
        .allocate_all([unit_layout(8), unit_layout(8)])
        .unwrap();
    assert_eq!(taken.len(), 2);
}

#[test]
fn an_alignment_past_a_unit_is_refused_without_growing() {
    let mut memory = Memory::new();
    let layout = Layout::from_size_align(UNIT, 2 * UNIT).unwrap();
    assert_eq!(
        memory.allocate(layout).unwrap_err(),
        AllocError::Alignment { align: 2 * UNIT }
    );
    assert_eq!(memory.arena_count(), 0);
}

#[test]
fn a_range_reserved_is_then_allocated_without_growing() {
    let mut memory = Memory::new();
    memory.try_reserve_range(1000 * UNIT).unwrap();
    let (arenas, capacity) = (memory.arena_count(), memory.capacity());
    assert!(memory.largest_free() >= 1000 * UNIT);
    let _range = memory.allocate(unit_layout(1000)).unwrap();
    assert_eq!(
        (memory.arena_count(), memory.capacity()),
        (arenas, capacity)
    );
    // A reserve that already fits adds nothing.
    memory.try_reserve_range(UNIT).unwrap();
    assert_eq!(memory.arena_count(), arenas);
}

#[test]
fn a_reserve_past_the_limit_is_refused() {
    let mut memory = Memory::new();
    memory.set_limit(Some(8 * UNIT));
    assert!(matches!(
        memory.try_reserve_range(9 * UNIT),
        Err(AllocError::NoRoom { .. })
    ));
    assert_eq!(memory.capacity(), 0);
}

#[test]
fn a_shrink_gives_back_empty_arenas_largest_first_and_keeps_the_minimum() {
    let mut memory = Memory::with_capacity(8 * UNIT).unwrap();
    let first = memory.allocate(unit_layout(8)).unwrap();
    let second = memory.allocate(unit_layout(8)).unwrap(); // an arena of 8
    let third = memory.allocate(unit_layout(16)).unwrap(); // an arena of 16
    assert_eq!(memory.arena_count(), 3);
    memory.free(second).unwrap();
    memory.free(third).unwrap();
    // Keeping 20 of 32 units: the empty arena of 16 would leave 16, so it stays, and the empty one
    // of 8 goes.
    memory.shrink_to(20 * UNIT);
    assert_eq!((memory.arena_count(), memory.capacity()), (2, 24 * UNIT));
    // Keeping 8: the arena of 16 goes too.
    memory.shrink_to(8 * UNIT);
    assert_eq!((memory.arena_count(), memory.capacity()), (1, 8 * UNIT));
    // The used arena is never given back.
    memory.free(first).unwrap();
    memory.shrink_to_fit();
    assert_eq!((memory.arena_count(), memory.capacity()), (0, 0));
}

#[test]
fn an_allocation_freed_by_another_memory_is_given_back() {
    let mut one = Memory::new();
    let mut other = Memory::with_capacity(UNIT).unwrap();
    let allocation = one.allocate(unit_layout(1)).unwrap();
    let refused = other.free(allocation).unwrap_err();
    one.free(refused.into_allocation()).unwrap();
    assert_eq!(one.allocated(), 0);
}

#[test]
fn an_arena_full_of_allocations_makes_the_memory_grow() {
    let mut memory = Memory::with_capacity(MAX_ALLOCATIONS as usize * 2 * UNIT).unwrap();
    let allocations: Vec<_> = (0..MAX_ALLOCATIONS)
        .map(|_| memory.allocate(unit_layout(1)).unwrap())
        .collect();
    assert_eq!(memory.arena_count(), 1);
    let _one_more = memory.allocate(unit_layout(1)).unwrap();
    assert_eq!(memory.arena_count(), 2);
    drop(allocations);
}

#[test]
fn a_memory_crosses_threads() {
    fn assert_send<T: Send>() {}
    assert_send::<Memory>();
}

#[test]
fn a_size_past_what_an_arena_holds_is_refused_without_a_panic() {
    let mut memory = Memory::with_capacity(UNIT).unwrap();
    assert!(matches!(
        memory.try_reserve_range(usize::MAX),
        Err(AllocError::NoRoom { .. })
    ));
    let huge = Layout::from_size_align(isize::MAX as usize, 1).unwrap();
    assert!(matches!(
        memory.allocate(huge),
        Err(AllocError::NoRoom { .. })
    ));
    assert_eq!(memory.arena_count(), 1);
}

#[test]
fn a_reserve_counts_an_arena_full_of_allocations_as_giving_nothing() {
    let mut memory = Memory::with_capacity(MAX_ALLOCATIONS as usize * 2 * UNIT).unwrap();
    let _filled: Vec<_> = (0..MAX_ALLOCATIONS)
        .map(|_| memory.allocate(unit_layout(1)).unwrap())
        .collect();
    memory.try_reserve_range(UNIT).unwrap();
    assert_eq!(memory.arena_count(), 2, "the full arena gives no range");
    let _one_more = memory.allocate(unit_layout(1)).unwrap();
    assert_eq!(memory.arena_count(), 2, "the reserved arena gave it");
}

#[test]
fn arenas_full_of_allocations_under_a_limit_are_refused_as_too_many() {
    let capacity = MAX_ALLOCATIONS as usize * 2 * UNIT;
    let mut memory = Memory::with_capacity(capacity).unwrap();
    memory.set_limit(Some(capacity));
    let _filled: Vec<_> = (0..MAX_ALLOCATIONS)
        .map(|_| memory.allocate(unit_layout(1)).unwrap())
        .collect();
    assert_eq!(
        memory.allocate(unit_layout(1)).unwrap_err(),
        AllocError::TooManyAllocations {
            max: MAX_ALLOCATIONS
        }
    );
}

#[test]
fn a_shrink_keeps_an_arena_with_a_live_allocation() {
    let mut memory = Memory::new();
    let allocation = memory.allocate(unit_layout(4)).unwrap();
    memory.shrink_to_fit();
    assert_eq!(memory.arena_count(), 1);
    memory.free(allocation).unwrap();
    memory.shrink_to_fit();
    assert_eq!(memory.arena_count(), 0);
}
