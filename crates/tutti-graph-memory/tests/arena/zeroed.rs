//! Property 4: fresh memory reads as zeros, after a free and after a buffer of another type.

use tutti_graph_memory::UNIT;

#[test]
fn a_range_freed_and_handed_out_again_reads_as_zeros() {
    let mut arena = crate::arena(4);
    let mut buffer = crate::allocate_units(&mut arena, 4)
        .into_buffer::<u32>(4 * UNIT / 4)
        .unwrap();
    buffer.as_mut_slice().fill(u32::MAX);
    arena.free(buffer.into_allocation()).unwrap();
    let again = crate::allocate_units(&mut arena, 4)
        .into_buffer::<u32>(4 * UNIT / 4)
        .unwrap();
    assert!(again.as_slice().iter().all(|&x| x == 0));
    arena.free(again.into_allocation()).unwrap();
}

#[test]
fn a_range_that_overlaps_a_freed_one_in_part_reads_as_zeros() {
    let mut arena = crate::arena(8);
    let mut first = crate::allocate_units(&mut arena, 3)
        .into_buffer::<u8>(3 * UNIT)
        .unwrap();
    first.as_mut_slice().fill(0xAB);
    arena.free(first.into_allocation()).unwrap();
    // Whatever offsets the allocator picks, every range it gives now reads as zeros.
    let pieces: Vec<_> = (0..8)
        .map(|_| {
            crate::allocate_units(&mut arena, 1)
                .into_buffer::<u8>(UNIT)
                .unwrap()
        })
        .collect();
    assert!(
        pieces
            .iter()
            .all(|piece| piece.as_slice().iter().all(|&b| b == 0))
    );
    for piece in pieces {
        arena.free(piece.into_allocation()).unwrap();
    }
}

#[test]
fn an_allocation_that_stored_a_buffer_reads_as_zeros_as_another_type() {
    let mut arena = crate::arena(1);
    let mut floats = crate::allocate_units(&mut arena, 1)
        .into_buffer::<f32>(16)
        .unwrap();
    floats.as_mut_slice().fill(1.5);
    let ints = floats.into_allocation().into_buffer::<u32>(16).unwrap();
    assert!(ints.as_slice().iter().all(|&x| x == 0));
    arena.free(ints.into_allocation()).unwrap();
}

#[test]
fn a_buffer_given_back_and_taken_again_as_the_same_type_reads_as_zeros() {
    let mut arena = crate::arena(1);
    let mut buffer = crate::allocate_units(&mut arena, 1)
        .into_buffer::<u64>(8)
        .unwrap();
    buffer.as_mut_slice()[3] = 7;
    let again = buffer.into_allocation().into_buffer::<u64>(8).unwrap();
    assert_eq!(again.as_slice(), [0; 8]);
    arena.free(again.into_allocation()).unwrap();
}

/// A range that starts in memory used before and ends in memory never handed out reads as zeros
/// over both parts.
#[test]
fn a_range_that_straddles_memory_used_before_and_never_used_reads_as_zeros() {
    let mut arena = crate::arena(4);
    let mut used = crate::allocate_units(&mut arena, 2)
        .into_buffer::<u8>(2 * UNIT)
        .unwrap();
    used.as_mut_slice().fill(0xCD);
    arena.free(used.into_allocation()).unwrap();
    // The arena is one free range again: the whole of it starts where the used part did.
    let all = crate::allocate_units(&mut arena, 4)
        .into_buffer::<u8>(4 * UNIT)
        .unwrap();
    assert!(all.as_slice().iter().all(|&b| b == 0));
    arena.free(all.into_allocation()).unwrap();
}
