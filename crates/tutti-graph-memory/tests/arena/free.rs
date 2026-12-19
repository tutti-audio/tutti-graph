//! Property 3: a range is freed once, by move, and only by its arena.

use tutti_graph_memory::UNIT;

#[test]
fn a_freed_range_is_free_for_the_next_allocation() {
    let mut arena = crate::arena(4);
    let all = crate::take(&mut arena, 4);
    assert!(arena.allocate(crate::units(1)).is_err());
    arena.free(all);
    let again = crate::take(&mut arena, 4);
    assert_eq!(again.len(), 4 * UNIT);
    arena.free(again);
}

#[test]
#[should_panic(expected = "an allocation is freed by the arena that made it")]
fn an_allocation_freed_by_another_arena_panics_by_name() {
    let mut first = crate::arena(4);
    let mut second = crate::arena(4);
    let allocation = crate::take(&mut first, 1);
    second.free(allocation);
}

#[test]
fn a_dropped_allocation_keeps_its_range_taken() {
    let mut arena = crate::arena(4);
    drop(crate::take(&mut arena, 4));
    assert_eq!(arena.allocated(), 4 * UNIT);
    assert!(arena.allocate(crate::units(1)).is_err());
}
