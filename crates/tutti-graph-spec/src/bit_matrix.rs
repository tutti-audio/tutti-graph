//! [`BitMatrix`], a table of bits for the relations a compile and its verifier compute over tasks and values.

/// The number of bits in one word of a row.
const WORD_BITS: usize = u64::BITS as usize;

/// A table of `rows` by `columns` bits: one relation over small integers, such as "task `row` leads to task
/// `column`".
///
/// A row is consecutive `u64` words, so combining two rows costs one pass over the words. The table is built on the
/// control side and never grows.
///
/// A method that takes a `row` or a `column` panics when it is out of range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BitMatrix {
    columns: usize,
    words_per_row: usize,
    words: Vec<u64>,
}

impl BitMatrix {
    /// A table of `rows` by `columns` bits, all clear.
    #[must_use]
    pub fn new(rows: usize, columns: usize) -> Self {
        let words_per_row = columns.div_ceil(WORD_BITS);
        Self {
            columns,
            words_per_row,
            words: vec![0; rows * words_per_row],
        }
    }

    /// The number of rows.
    #[inline]
    #[must_use]
    pub fn rows(&self) -> usize {
        self.words
            .len()
            .checked_div(self.words_per_row)
            .unwrap_or(0)
    }

    /// The number of columns.
    #[inline]
    #[must_use]
    pub const fn columns(&self) -> usize {
        self.columns
    }

    /// Whether the bit at `row` and `column` is set.
    ///
    /// # Panics
    ///
    /// If `row` or `column` is out of range.
    #[inline]
    #[must_use]
    pub fn contains(&self, row: usize, column: usize) -> bool {
        assert!(
            column < self.columns,
            "column {column} is out of range of the {} columns",
            self.columns
        );
        self.words[row * self.words_per_row + column / WORD_BITS] >> (column % WORD_BITS) & 1 == 1
    }

    /// Sets the bit at `row` and `column`.
    ///
    /// # Panics
    ///
    /// If `row` or `column` is out of range.
    #[inline]
    pub fn insert(&mut self, row: usize, column: usize) {
        assert!(
            column < self.columns,
            "column {column} is out of range of the {} columns",
            self.columns
        );
        self.words[row * self.words_per_row + column / WORD_BITS] |= 1 << (column % WORD_BITS);
    }

    /// Clears every bit of `row`.
    #[inline]
    pub fn clear_row(&mut self, row: usize) {
        self.row_mut(row).fill(0);
    }

    /// Sets every bit of `row`, in every column.
    #[inline]
    pub fn fill_row(&mut self, row: usize) {
        let last_bits = self.columns % WORD_BITS;
        let words = self.row_mut(row);
        words.fill(u64::MAX);
        if last_bits != 0
            && let Some(last) = words.last_mut()
        {
            *last = (1 << last_bits) - 1;
        }
    }

    /// Sets in `into` every bit that is set in row `from`: the union of the two rows.
    #[inline]
    pub fn union_row(&mut self, into: usize, from: usize) {
        for word in 0..self.words_per_row {
            let bits = self.words[from * self.words_per_row + word];
            self.words[into * self.words_per_row + word] |= bits;
        }
    }

    /// Sets in row `into` of `self` every bit that is set in row `from` of `other`, a table of the same columns.
    ///
    /// # Panics
    ///
    /// If the tables have different columns, or a row is out of range.
    #[inline]
    pub fn union_row_from(&mut self, into: usize, other: &Self, from: usize) {
        assert_eq!(
            self.columns, other.columns,
            "the tables have the same columns"
        );
        for (word, &bits) in self.row_mut(into).iter_mut().zip(other.row(from)) {
            *word |= bits;
        }
    }

    /// Keeps in row `into` of `self` only the bits that are set in row `from` of `other`, a table of the same
    /// columns: the intersection of the two rows.
    ///
    /// # Panics
    ///
    /// If the tables have different columns, or a row is out of range.
    #[inline]
    pub fn intersect_row_from(&mut self, into: usize, other: &Self, from: usize) {
        assert_eq!(
            self.columns, other.columns,
            "the tables have the same columns"
        );
        for (word, &bits) in self.row_mut(into).iter_mut().zip(other.row(from)) {
            *word &= bits;
        }
    }

    /// Sets the bit at `(column, row)` wherever the bit at `(row, column)` is set, so a relation
    /// over the rows becomes symmetric.
    ///
    /// It moves 64 by 64 blocks of bits, a word per row at a time, so it costs a few word operations per 64 pairs.
    ///
    /// # Panics
    ///
    /// If the table is not square.
    pub fn symmetrize(&mut self) {
        let size = self.columns;
        assert_eq!(self.rows(), size, "the table is square");
        let stride = self.words_per_row;
        // The block of 64 rows from `row` at the word `column`; rows past the last are zero.
        let gather = |matrix: &Self, row: usize, column: usize| -> [u64; WORD_BITS] {
            std::array::from_fn(|at| {
                let row = row * WORD_BITS + at;
                if row < size {
                    matrix.words[row * stride + column]
                } else {
                    0
                }
            })
        };
        for row in 0..stride {
            for column in row..stride {
                let mut upper = gather(self, row, column);
                let mut lower = gather(self, column, row);
                transpose_block(&mut upper);
                transpose_block(&mut lower);
                for at in 0..WORD_BITS {
                    let (first, second) = (row * WORD_BITS + at, column * WORD_BITS + at);
                    if first < size {
                        self.words[first * stride + column] |= lower[at];
                    }
                    if second < size {
                        self.words[second * stride + row] |= upper[at];
                    }
                }
            }
        }
    }

    /// The columns set in `row`, in increasing order.
    #[inline]
    pub fn iter_ones(&self, row: usize) -> impl Iterator<Item = usize> + '_ {
        self.row(row)
            .iter()
            .enumerate()
            .flat_map(|(at, &word)| OnesInWord { word }.map(move |bit| at * WORD_BITS + bit))
    }

    /// The bits of `row`, to test many columns of one row without computing its place each time.
    ///
    /// # Panics
    ///
    /// If `row` is out of range.
    #[inline]
    #[must_use]
    pub fn row_bits(&self, row: usize) -> BitRow<'_> {
        BitRow {
            columns: self.columns,
            words: self.row(row),
        }
    }

    #[inline]
    fn row(&self, row: usize) -> &[u64] {
        &self.words[row * self.words_per_row..(row + 1) * self.words_per_row]
    }

    #[inline]
    fn row_mut(&mut self, row: usize) -> &mut [u64] {
        &mut self.words[row * self.words_per_row..(row + 1) * self.words_per_row]
    }
}

/// Transposes a block of 64 by 64 bits, in which bit `c` of word `r` is the element `(r, c)`.
fn transpose_block(block: &mut [u64; WORD_BITS]) {
    let mut half = WORD_BITS / 2;
    let mut low = u64::MAX >> half;
    while half != 0 {
        let mut at = 0;
        while at < WORD_BITS {
            // Swaps the high half of word `at` with the low half of word `at + half`.
            let swap = ((block[at] >> half) ^ block[at + half]) & low;
            block[at] ^= swap << half;
            block[at + half] ^= swap;
            at = (at + half + 1) & !half;
        }
        half >>= 1;
        low ^= low << half;
    }
}

/// The positions of the set bits of one word, lowest first.
struct OnesInWord {
    word: u64,
}

impl Iterator for OnesInWord {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        if self.word == 0 {
            return None;
        }
        let bit = self.word.trailing_zeros() as usize;
        // Clears the lowest set bit.
        self.word &= self.word - 1;
        Some(bit)
    }
}

/// One row of a [`BitMatrix`].
#[derive(Clone, Copy, Debug)]
pub struct BitRow<'a> {
    columns: usize,
    words: &'a [u64],
}

impl BitRow<'_> {
    /// Whether the bit at `column` is set.
    ///
    /// # Panics
    ///
    /// If `column` is out of range.
    #[inline]
    #[must_use]
    pub fn contains(&self, column: usize) -> bool {
        assert!(
            column < self.columns,
            "column {column} is out of range of the {} columns",
            self.columns
        );
        self.words[column / WORD_BITS] >> (column % WORD_BITS) & 1 == 1
    }
}
