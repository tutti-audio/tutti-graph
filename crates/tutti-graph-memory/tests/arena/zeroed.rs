//! Property 4: fresh memory reads as zeros, after a free and after a buffer of another type.

use tutti_graph_memory::UNIT;

#[test]
fn a_range_freed_and_handed_out_again_reads_as_zeros() {
    let mut arena = crate::arena(4);
    let mut buffer = crate::take(&mut arena, 4).into_buffer::<u32>(4 * UNIT / 4);
    buffer.as_mut_slice().fill(u32::MAX);
    arena.free(buffer.into_allocation());
    let again = crate::take(&mut arena, 4).into_buffer::<u32>(4 * UNIT / 4);
    assert!(again.as_slice().iter().all(|&x| x == 0));
    arena.free(again.into_allocation());
}

#[test]
fn a_range_that_overlaps_a_freed_one_in_part_reads_as_zeros() {
    let mut arena = crate::arena(8);
    let mut first = crate::take(&mut arena, 3).into_buffer::<u8>(3 * UNIT);
    first.as_mut_slice().fill(0xAB);
    arena.free(first.into_allocation());
    // Whatever offsets the allocator picks, every range it gives now reads as zeros.
    let pieces: Vec<_> = (0..8)
        .map(|_| crate::take(&mut arena, 1).into_buffer::<u8>(UNIT))
        .collect();
    assert!(
        pieces
            .iter()
            .all(|piece| piece.as_slice().iter().all(|&b| b == 0))
    );
    for piece in pieces {
        arena.free(piece.into_allocation());
    }
}

#[test]
fn an_allocation_that_held_a_buffer_reads_as_zeros_as_another_type() {
    let mut arena = crate::arena(1);
    let mut floats = crate::take(&mut arena, 1).into_buffer::<f32>(16);
    floats.as_mut_slice().fill(1.5);
    let ints = floats.into_allocation().into_buffer::<u32>(16);
    assert!(ints.as_slice().iter().all(|&x| x == 0));
    arena.free(ints.into_allocation());
}

#[test]
fn a_buffer_given_back_and_taken_again_as_the_same_type_reads_as_zeros() {
    let mut arena = crate::arena(1);
    let mut buffer = crate::take(&mut arena, 1).into_buffer::<u64>(8);
    buffer.as_mut_slice()[3] = 7;
    let again = buffer.into_allocation().into_buffer::<u64>(8);
    assert_eq!(again.as_slice(), [0; 8]);
    arena.free(again.into_allocation());
}

/// A range that starts in memory used before and ends in memory never handed out reads as zeros
/// over both parts.
#[test]
fn a_range_that_straddles_memory_used_before_and_never_used_reads_as_zeros() {
    let mut arena = crate::arena(4);
    let mut used = crate::take(&mut arena, 2).into_buffer::<u8>(2 * UNIT);
    used.as_mut_slice().fill(0xCD);
    arena.free(used.into_allocation());
    // The arena is one free range again: the whole of it starts where the used part did.
    let all = crate::take(&mut arena, 4).into_buffer::<u8>(4 * UNIT);
    assert!(all.as_slice().iter().all(|&b| b == 0));
    arena.free(all.into_allocation());
}
