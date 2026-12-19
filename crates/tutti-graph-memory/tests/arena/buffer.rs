//! Properties 5 and 6: a buffer is a typed view of its range, owned alone.

use bytemuck::Zeroable;
use tutti_graph_memory::UNIT;

#[derive(Clone, Copy, Debug, PartialEq, Zeroable)]
#[repr(C, align(64))]
struct Line {
    first: u32,
}

#[test]
fn a_buffer_reads_back_what_it_wrote() {
    let mut arena = crate::arena(2);
    let mut buffer = crate::take(&mut arena, 2).into_buffer::<u16>(64);
    for (i, value) in buffer.as_mut_slice().iter_mut().enumerate() {
        *value = i as u16 * 3;
    }
    assert_eq!(buffer.len(), 64);
    assert!(
        buffer
            .as_slice()
            .iter()
            .enumerate()
            .all(|(i, &v)| v == i as u16 * 3)
    );
    arena.free(buffer.into_allocation());
}

#[test]
fn a_type_aligned_to_a_unit_fits_and_every_value_is_aligned() {
    let mut arena = crate::arena(8);
    // Skew the arena so the next range does not start at offset zero.
    let skew = crate::take(&mut arena, 1);
    let mut lines = crate::take(&mut arena, 3).into_buffer::<Line>(3);
    for line in lines.as_mut_slice() {
        assert_eq!((line as *mut Line as usize) % UNIT, 0);
        line.first = 9;
    }
    assert_eq!(lines.as_slice(), [Line { first: 9 }; 3]);
    arena.free(lines.into_allocation());
    arena.free(skew);
}

#[test]
fn a_buffer_of_no_values_is_empty() {
    let mut arena = crate::arena(1);
    let buffer = crate::take(&mut arena, 1).into_buffer::<f64>(0);
    assert!(buffer.is_empty());
    assert!(buffer.as_slice().is_empty());
    arena.free(buffer.into_allocation());
}

#[test]
#[should_panic(expected = "17 values do not fit an allocation of 64 bytes")]
fn more_values_than_the_range_holds_panics_by_name() {
    let mut arena = crate::arena(1);
    let _ = crate::take(&mut arena, 1).into_buffer::<f32>(17);
}

#[test]
fn as_many_values_as_the_range_holds_fit() {
    let mut arena = crate::arena(1);
    let buffer = crate::take(&mut arena, 1).into_buffer::<f32>(16);
    arena.free(buffer.into_allocation());
}

#[test]
fn buffers_of_two_allocations_never_share_a_byte() {
    let mut arena = crate::arena(4);
    let mut first = crate::take(&mut arena, 2).into_buffer::<u8>(2 * UNIT);
    let mut second = crate::take(&mut arena, 2).into_buffer::<u8>(2 * UNIT);
    first.as_mut_slice().fill(1);
    second.as_mut_slice().fill(2);
    assert!(first.as_slice().iter().all(|&b| b == 1));
    assert!(second.as_slice().iter().all(|&b| b == 2));
    arena.free(first.into_allocation());
    arena.free(second.into_allocation());
}

#[test]
fn a_buffer_is_send_and_sync_when_its_values_are() {
    fn both<T: Send + Sync>() {}
    both::<tutti_graph_memory::Buffer<f32>>();
    both::<tutti_graph_memory::SharedBuffer<f32>>();
    both::<tutti_graph_memory::Allocation>();
}

#[test]
fn a_buffer_outlives_its_arena_and_reads_what_it_wrote() {
    let mut arena = crate::arena(1);
    let mut buffer = crate::take(&mut arena, 1).into_buffer::<u32>(16);
    drop(arena);
    buffer.as_mut_slice().fill(3);
    assert_eq!(buffer.as_slice(), [3; 16]);
}

#[test]
fn a_buffer_of_zero_sized_values_holds_any_number_and_is_borrowed_by_range() {
    let mut arena = crate::arena(1);
    let buffer = crate::take(&mut arena, 1).into_buffer::<()>(usize::MAX);
    assert_eq!(buffer.len(), usize::MAX);
    let shared = buffer.into_shared([10]);
    let borrow = shared.borrow_mut(0..5);
    assert_eq!(shared.borrow(10..usize::MAX).len(), usize::MAX - 10);
    assert!(shared.try_borrow(4..6).is_err());
    drop(borrow);
    arena.free(shared.into_buffer().into_allocation());
}
