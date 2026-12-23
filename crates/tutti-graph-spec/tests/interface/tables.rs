//! The two tables a compile and its verifier compute with: a bit matrix and disjoint sets.

use tutti_graph_spec::{BitMatrix, DisjointSets};

/// The columns of `row`, as a list.
fn ones(matrix: &BitMatrix, row: usize) -> Vec<usize> {
    matrix.iter_ones(row).collect()
}

#[test]
fn a_matrix_keeps_each_bit_apart_across_the_word_boundaries() {
    // 130 columns span three 64-bit words: columns 63, 64, 127 and 128 sit on either side of a
    // boundary, and a bit of one row never shows in the next.
    let mut matrix = BitMatrix::new(3, 130);
    assert_eq!((matrix.rows(), matrix.columns()), (3, 130));
    for column in [0, 63, 64, 127, 128, 129] {
        matrix.insert(1, column);
    }
    assert_eq!(ones(&matrix, 1), [0, 63, 64, 127, 128, 129]);
    assert!(ones(&matrix, 0).is_empty());
    assert!(ones(&matrix, 2).is_empty());
    assert!(matrix.contains(1, 64));
    assert!(!matrix.contains(1, 65));
    assert!(!matrix.contains(2, 0));
    let row = matrix.row_bits(1);
    assert!(row.contains(127) && !row.contains(126));
}

#[test]
fn a_full_row_holds_exactly_its_columns_and_a_cleared_one_none() {
    // A row of 70 columns fills one whole word and 6 bits of the next: the 58 bits past column 69
    // are no columns and stay clear.
    let mut matrix = BitMatrix::new(2, 70);
    matrix.fill_row(0);
    assert_eq!(ones(&matrix, 0), (0..70).collect::<Vec<_>>());
    matrix.clear_row(0);
    assert!(ones(&matrix, 0).is_empty());
}

#[test]
fn rows_combine_as_the_union_and_the_intersection_of_their_sets() {
    let mut matrix = BitMatrix::new(2, 100);
    let mut other = BitMatrix::new(1, 100);
    for column in [1, 70, 99] {
        matrix.insert(0, column);
    }
    for column in [2, 70] {
        matrix.insert(1, column);
    }
    matrix.union_row(0, 1);
    assert_eq!(ones(&matrix, 0), [1, 2, 70, 99]);
    for column in [2, 99, 50] {
        other.insert(0, column);
    }
    matrix.intersect_row_from(0, &other, 0);
    assert_eq!(ones(&matrix, 0), [2, 99]);
    matrix.union_row_from(1, &other, 0);
    assert_eq!(ones(&matrix, 1), [2, 50, 70, 99]);
}

#[test]
#[should_panic(expected = "out of range")]
fn a_column_past_the_matrix_is_refused() {
    let mut matrix = BitMatrix::new(1, 64);
    matrix.insert(0, 64);
}

#[test]
fn every_integer_starts_in_a_set_of_its_own() {
    let mut sets = DisjointSets::new(4);
    assert_eq!(sets.len(), 4);
    assert!(!sets.is_empty() && DisjointSets::new(0).is_empty());
    assert_eq!(
        (0..4).map(|member| sets.root(member)).collect::<Vec<_>>(),
        [0, 1, 2, 3]
    );
}

#[test]
fn a_join_keeps_the_root_of_the_first_set_and_merges_whole_sets() {
    // Joining 3 into 2, then 2 into 0, puts 0, 2 and 3 in one set named 0; 1 and 4 stay alone. The
    // order of the joins names the root, whatever the members' numbers.
    let mut sets = DisjointSets::new(5);
    sets.join(2, 3);
    assert_eq!((sets.root(3), sets.root(2)), (2, 2));
    sets.join(0, 3);
    assert_eq!(
        (0..5).map(|member| sets.root(member)).collect::<Vec<_>>(),
        [0, 1, 0, 0, 4]
    );
    sets.join(4, 0);
    assert_eq!(
        (0..5).map(|member| sets.root(member)).collect::<Vec<_>>(),
        [4, 1, 4, 4, 4]
    );
}

#[test]
fn a_long_chain_names_one_root_from_every_member() {
    // Each join hangs the next integer under the chain so far: 0 <- 1 <- 2 <- ... <- 999 in one set,
    // named 0, and asking twice (after the first walk halves the path) gives the same answer.
    let mut sets = DisjointSets::new(1000);
    for member in 1..1000 {
        sets.join(member - 1, member);
    }
    for _ in 0..2 {
        assert!((0..1000).all(|member| sets.root(member) == 0));
    }
}

/// A fixed-seed xorshift generator.
struct Random(u64);

impl Random {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }
}

#[test]
fn symmetrize_sets_each_bit_whose_mirror_is_set_across_the_word_boundaries() {
    let mut random = Random(0x1234_5678_9abc_def1);
    for size in [1, 2, 63, 64, 65, 127, 128, 130, 200] {
        for density in [0, 2, 7, 20] {
            let mut matrix = BitMatrix::new(size, size);
            let mut input = vec![false; size * size];
            for row in 0..size {
                for column in 0..size {
                    if random.below(100) < density {
                        matrix.insert(row, column);
                        input[row * size + column] = true;
                    }
                }
            }
            matrix.symmetrize();
            for row in 0..size {
                for column in 0..size {
                    assert_eq!(
                        matrix.contains(row, column),
                        input[row * size + column] || input[column * size + row],
                        "bit {row},{column} of {size}"
                    );
                }
            }
        }
    }
}

#[test]
#[should_panic(expected = "square")]
fn symmetrize_refuses_a_table_that_is_not_square() {
    BitMatrix::new(2, 3).symmetrize();
}

#[test]
fn two_partitions_are_equal_whatever_joins_made_them() {
    let mut one = DisjointSets::new(4);
    one.join(0, 1);
    one.join(1, 2);
    let mut other = DisjointSets::new(4);
    other.join(2, 1);
    other.join(2, 0);
    assert_eq!(one, other);
    other.join(2, 3);
    assert_ne!(one, other);
}
