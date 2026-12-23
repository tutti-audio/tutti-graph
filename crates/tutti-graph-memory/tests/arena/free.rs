//! Property 3: a range is freed once, by move, and only by its arena.

use tutti_graph_memory::UNIT;

#[test]
fn a_freed_range_is_free_for_the_next_allocation() {
    let mut arena = crate::arena(4);
    let all = crate::allocate_units(&mut arena, 4);
    assert!(arena.allocate(crate::unit_layout(1)).is_err());
    arena.free(all).unwrap();
    let again = crate::allocate_units(&mut arena, 4);
    assert_eq!(again.len(), 4 * UNIT);
    arena.free(again).unwrap();
}

#[test]
fn an_allocation_freed_by_another_arena_is_given_back_and_frees_in_its_own() {
    let mut first = crate::arena(4);
    let mut second = crate::arena(4);
    let allocation = crate::allocate_units(&mut first, 1);
    let refused = second.free(allocation).unwrap_err();
    assert_eq!(
        refused.to_string(),
        "the allocation was made by another arena"
    );
    assert_eq!(second.allocated(), 0);
    first.free(refused.into_allocation()).unwrap();
    assert_eq!(first.allocated(), 0);
}

#[test]
fn a_dropped_allocation_keeps_its_range_taken() {
    let mut arena = crate::arena(4);
    drop(crate::allocate_units(&mut arena, 4));
    assert_eq!(arena.allocated(), 4 * UNIT);
    assert!(arena.allocate(crate::unit_layout(1)).is_err());
}
