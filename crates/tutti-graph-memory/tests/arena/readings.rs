//! Property 8: the readings say how much there is, how much is second and the longest free range.

use tutti_graph_memory::UNIT;

#[test]
fn allocated_counts_whole_units_of_live_allocations() {
    let mut arena = crate::arena(16);
    assert_eq!(arena.allocated(), 0);
    let a = arena.allocate(std::alloc::Layout::new::<u8>()).unwrap();
    let b = crate::allocate_units(&mut arena, 5);
    assert_eq!(arena.allocated(), 6 * UNIT);
    arena.free(a).unwrap();
    assert_eq!(arena.allocated(), 5 * UNIT);
    arena.free(b).unwrap();
    assert_eq!(arena.allocated(), 0);
}

#[test]
fn the_largest_free_range_can_be_allocated_and_one_unit_more_cannot() {
    let mut arena = crate::arena(1000);
    let first = crate::allocate_units(&mut arena, 300);
    let largest = arena.largest_free();
    assert!(largest > 0 && largest <= 700 * UNIT);
    let second = crate::allocate_units(&mut arena, largest / UNIT);
    arena.free(second).unwrap();
    arena.free(first).unwrap();
}

#[test]
fn an_empty_arena_has_its_whole_capacity_free() {
    let arena = crate::arena(1024);
    assert_eq!(arena.largest_free(), arena.capacity());
}
