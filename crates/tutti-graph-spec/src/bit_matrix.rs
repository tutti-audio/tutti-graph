//! [`BitMatrix`], a table of bits that a compiler and the verifier use for relations between tasks
//! and values.

/// The number of bits in one word of a row.
const WORD_BITS: usize = u64::BITS as usize;

/// A table of `rows` by `columns` bits, such as "task `row` leads to task `column`".
///
/// A compiler writer uses it to work out which tasks come before which. Each row is stored as
/// `u64` words, so combining two rows is one pass over them. It never grows.
///
/// # Examples
///
/// Which task leads to which, for a chain of three:
///
/// ```
/// use tutti_graph_spec::BitMatrix;
///
/// let mut leads_to = BitMatrix::new(3, 3);
/// leads_to.insert(1, 2);
/// leads_to.insert(0, 1);
/// // Task 0 leads to whatever task 1 leads to.
/// leads_to.union_row(0, 1);
/// assert_eq!(leads_to.iter_ones(0).collect::<Vec<_>>(), [1, 2]);
/// assert!(leads_to.contains(0, 2));
/// assert!(!leads_to.contains(2, 0));
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct BitMatrix {
    columns: usize,
    words_per_row: usize,
    words: Vec<u64>,
}

impl BitMatrix {
    /// Creates a table of `rows` by `columns` bits, all clear. See [`BitMatrix`] for an example.
    #[must_use]
    pub fn new(rows: usize, columns: usize) -> Self {
        let words_per_row = columns.div_ceil(WORD_BITS);
        Self {
            columns,
            words_per_row,
            words: vec![0; rows * words_per_row],
        }
    }

    /// Returns the number of rows.
    ///
    /// A table with no columns reports 0 rows.
    #[inline]
    #[must_use]
    pub fn rows(&self) -> usize {
        self.words
            .len()
            .checked_div(self.words_per_row)
            .unwrap_or(0)
    }

    /// Returns the number of columns.
    #[inline]
    #[must_use]
    pub const fn columns(&self) -> usize {
        self.columns
    }

    /// Returns whether the bit at `row` and `column` is set. See [`BitMatrix`] for an example.
    ///
    /// # Panics
    ///
    /// Panics if `row` or `column` is out of range.
    #[inline]
    #[must_use]
    pub fn contains(&self, row: usize, column: usize) -> bool {
        self.row_bits(row).contains(column)
    }

    /// Sets the bit at `row` and `column`. See [`BitMatrix`] for an example.
    ///
    /// # Panics
    ///
    /// Panics if `row` or `column` is out of range.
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
    ///
    /// # Panics
    ///
    /// Panics if `row` is out of range.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_spec::BitMatrix;
    ///
    /// let mut bits = BitMatrix::new(1, 4);
    /// bits.fill_row(0);
    /// assert_eq!(bits.iter_ones(0).count(), 4);
    /// bits.clear_row(0);
    /// assert_eq!(bits.iter_ones(0).count(), 0);
    /// ```
    #[inline]
    pub fn clear_row(&mut self, row: usize) {
        self.row_mut(row).fill(0);
    }

    /// Sets every bit of `row`, in every column.
    ///
    /// # Panics
    ///
    /// Panics if `row` is out of range.
    ///
    /// See [`clear_row`](Self::clear_row) for an example.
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

    /// Sets in row `into` every bit that is set in row `from`.
    ///
    /// # Panics
    ///
    /// Panics if a row is out of range. See [`BitMatrix`] for an example.
    #[inline]
    pub fn union_row(&mut self, into: usize, from: usize) {
        for word in 0..self.words_per_row {
            let bits = self.words[from * self.words_per_row + word];
            self.words[into * self.words_per_row + word] |= bits;
        }
    }

    /// Sets in row `into` of `self` every bit set in row `from` of `other`.
    ///
    /// # Panics
    ///
    /// Panics if the tables have different numbers of columns, or a row is out of range.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_spec::BitMatrix;
    ///
    /// let (mut a, mut b) = (BitMatrix::new(1, 8), BitMatrix::new(1, 8));
    /// a.insert(0, 1);
    /// a.insert(0, 2);
    /// b.insert(0, 2);
    /// b.insert(0, 3);
    ///
    /// let mut union = a.clone();
    /// union.union_row_from(0, &b, 0);
    /// assert_eq!(union.iter_ones(0).collect::<Vec<_>>(), [1, 2, 3]);
    ///
    /// a.intersect_row_from(0, &b, 0);
    /// assert_eq!(a.iter_ones(0).collect::<Vec<_>>(), [2]);
    /// ```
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

    /// Keeps in row `into` of `self` only the bits also set in row `from` of `other`.
    ///
    /// # Panics
    ///
    /// Panics if the tables have different numbers of columns, or a row is out of range.
    ///
    /// See [`union_row_from`](Self::union_row_from) for an example.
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

    /// Sets the bit at `(column, row)` wherever `(row, column)` is set, making the relation go both
    /// ways.
    ///
    /// It works on blocks of 64 by 64 bits, so it is fast for large tables.
    ///
    /// # Panics
    ///
    /// Panics if the table is not square.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_spec::BitMatrix;
    ///
    /// let mut bits = BitMatrix::new(3, 3);
    /// bits.insert(0, 2);
    /// bits.symmetrize();
    /// assert!(bits.contains(2, 0));
    /// ```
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

    /// Returns the columns set in `row`, in increasing order.
    ///
    /// # Panics
    ///
    /// Panics if `row` is out of range. See [`BitMatrix`] for an example.
    #[inline]
    pub fn iter_ones(&self, row: usize) -> impl Iterator<Item = usize> + '_ {
        self.row(row)
            .iter()
            .enumerate()
            .flat_map(|(at, &word)| OnesInWord { word }.map(move |bit| at * WORD_BITS + bit))
    }

    /// Returns one row, to test many of its columns.
    ///
    /// # Panics
    ///
    /// Panics if `row` is out of range.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_spec::BitMatrix;
    ///
    /// let mut bits = BitMatrix::new(2, 8);
    /// bits.insert(1, 5);
    /// let row = bits.row_bits(1);
    /// assert!(row.contains(5) && !row.contains(4));
    /// ```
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
    /// Returns whether the bit at `column` is set. See [`BitMatrix::row_bits`] for an example.
    ///
    /// # Panics
    ///
    /// Panics if `column` is out of range.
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
