//! Property 7: a shared buffer is borrowed by range at run time, without waiting.

use std::sync::Barrier;
use tutti_graph_memory::{Arena, BorrowError, BorrowMutError, SharedBuffer};

/// 16 values of `u32` cut at 4, 8 and 12.
fn shared(arena: &mut Arena) -> SharedBuffer<u32> {
    crate::allocate_units(arena, 1)
        .into_buffer::<u32>(16)
        .unwrap()
        .into_shared([4, 8, 12])
}

#[test]
fn ranges_that_do_not_meet_are_borrowed_mutably_at_once() {
    let mut arena = crate::arena(1);
    let shared = shared(&mut arena);
    let mut low = shared.borrow_mut(&shared.region(0..8));
    let mut high = shared.borrow_mut(&shared.region(8..16));
    low.fill(1);
    high.fill(2);
    drop((low, high));
    assert_eq!(&*shared.borrow(&shared.region(6..10)), [1, 1, 2, 2]);
    arena.free(shared.into_buffer().into_allocation()).unwrap();
}

#[test]
fn shared_borrows_of_ranges_that_meet_are_granted_together() {
    let mut arena = crate::arena(1);
    let shared = shared(&mut arena);
    let a = shared.borrow(&shared.region(0..10));
    let b = shared.borrow(&shared.region(5..16));
    let c = shared.borrow(&shared.region(0..16));
    assert_eq!(a.len() + b.len() + c.len(), 10 + 11 + 16);
    drop((a, b, c));
    arena.free(shared.into_buffer().into_allocation()).unwrap();
}

#[test]
fn a_mutable_borrow_refuses_any_borrow_of_a_piece_it_meets() {
    let mut arena = crate::arena(1);
    let shared = shared(&mut arena);
    let borrow = shared.borrow_mut(&shared.region(4..8));
    // 7..9 meets the piece 4..8, and 2..5 meets it too, though neither range is within it.
    assert_eq!(
        shared.try_borrow(&shared.region(7..9)).unwrap_err(),
        BorrowError { range: 7..9 }
    );
    assert_eq!(
        shared.try_borrow_mut(&shared.region(2..5)).unwrap_err(),
        BorrowMutError { range: 2..5 }
    );
    // The pieces on either side are free.
    assert!(shared.try_borrow_mut(&shared.region(0..4)).is_ok());
    assert!(shared.try_borrow(&shared.region(8..16)).is_ok());
    drop(borrow);
    arena.free(shared.into_buffer().into_allocation()).unwrap();
}

#[test]
fn a_shared_borrow_refuses_a_mutable_one_of_a_piece_it_meets() {
    let mut arena = crate::arena(1);
    let shared = shared(&mut arena);
    let reading = shared.borrow(&shared.region(12..16));
    assert!(shared.try_borrow_mut(&shared.region(15..16)).is_err());
    assert!(shared.try_borrow(&shared.region(15..16)).is_ok());
    drop(reading);
    assert!(shared.try_borrow_mut(&shared.region(15..16)).is_ok());
    arena.free(shared.into_buffer().into_allocation()).unwrap();
}

#[test]
fn a_refused_borrow_takes_nothing() {
    let mut arena = crate::arena(1);
    let shared = shared(&mut arena);
    let borrow = shared.borrow_mut(&shared.region(8..12));
    // The refusal meets 0..4 and 4..8 before 8..12: it gives them back.
    assert!(shared.try_borrow_mut(&shared.region(0..16)).is_err());
    assert!(shared.try_borrow_mut(&shared.region(0..8)).is_ok());
    drop(borrow);
    assert!(shared.try_borrow_mut(&shared.region(0..16)).is_ok());
    arena.free(shared.into_buffer().into_allocation()).unwrap();
}

#[test]
fn an_empty_range_meets_no_piece() {
    let mut arena = crate::arena(1);
    let shared = shared(&mut arena);
    let all = shared.borrow_mut(&shared.region(0..16));
    assert!(
        shared
            .try_borrow_mut(&shared.region(5..5))
            .unwrap()
            .is_empty()
    );
    drop(all);
    arena.free(shared.into_buffer().into_allocation()).unwrap();
}

#[test]
#[should_panic(expected = "the range 0..4 meets a range that is borrowed")]
fn borrow_mut_of_a_borrowed_piece_panics_by_name() {
    let mut arena = crate::arena(1);
    let shared = shared(&mut arena);
    let _reading = shared.borrow(&shared.region(3..4));
    let _ = shared.borrow_mut(&shared.region(0..4));
}

#[test]
#[should_panic(expected = "the range 2..6 meets a range that is mutably borrowed")]
fn borrow_of_a_mutably_borrowed_piece_panics_by_name() {
    let mut arena = crate::arena(1);
    let shared = shared(&mut arena);
    let _writing = shared.borrow_mut(&shared.region(4..8));
    let _ = shared.borrow(&shared.region(2..6));
}

#[test]
#[should_panic(expected = "is not within the 16 values")]
fn a_range_past_the_buffer_panics_by_name() {
    let mut arena = crate::arena(1);
    let shared = shared(&mut arena);
    let _ = shared.try_borrow(&shared.region(10..17));
}

#[test]
#[should_panic(expected = "is of another buffer")]
fn a_region_of_another_buffer_panics_by_name() {
    let mut arena = crate::arena(2);
    let mine = shared(&mut arena);
    let other = shared(&mut arena);
    let _ = mine.try_borrow(&other.region(0..4));
}

#[test]
#[should_panic(expected = "a boundary is past the 16 values")]
fn a_boundary_past_the_buffer_panics_by_name() {
    let mut arena = crate::arena(1);
    let _ = crate::allocate_units(&mut arena, 1)
        .into_buffer::<u32>(16)
        .unwrap()
        .into_shared([17]);
}

#[test]
fn get_mut_and_into_buffer_see_every_borrows_writes() {
    let mut arena = crate::arena(1);
    let mut shared = shared(&mut arena);
    shared.borrow_mut(&shared.region(0..4)).fill(5);
    shared.get_mut()[15] = 6;
    let buffer = shared.into_buffer();
    assert_eq!(&buffer.as_slice()[..4], [5; 4]);
    assert_eq!(buffer.as_slice()[15], 6);
    arena.free(buffer.into_allocation()).unwrap();
}

/// Threads that each borrow their own range mutably while the others do, and a reader after them
/// that sees every write.
#[test]
fn threads_borrow_disjoint_ranges_at_once_and_a_later_borrow_sees_their_writes() {
    let mut arena = crate::arena(1);
    let shared = shared(&mut arena);
    let together = Barrier::new(4);
    std::thread::scope(|scope| {
        for quarter in 0..4u32 {
            let (shared, together) = (&shared, &together);
            scope.spawn(move || {
                let start = quarter as usize * 4;
                let mut mine = shared.borrow_mut(&shared.region(start..start + 4));
                // Every thread holds its borrow here at once.
                together.wait();
                mine.fill(quarter + 1);
            });
        }
    });
    assert_eq!(
        &*shared.borrow(&shared.region(0..16)),
        [1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4]
    );
    arena.free(shared.into_buffer().into_allocation()).unwrap();
}
