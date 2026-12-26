//! [`DisjointSets`], which a compiler and the verifier use to join in-place ports.

/// The numbers `0..len` split into sets, each named by one member, its *root*.
///
/// A compiler uses it to group values that must share memory. Each number starts in a set of its
/// own. It is a union-find forest, built away from the audio thread, and it never grows.
///
/// Two are equal when they make the same sets, however they were joined.
///
/// # Examples
///
/// ```
/// use tutti_graph_spec::DisjointSets;
///
/// let mut sets = DisjointSets::new(4);
/// assert_eq!(sets.len(), 4);
/// sets.join(0, 2);
/// assert_eq!(sets.root(2), 0);
/// assert_ne!(sets.root(1), sets.root(0));
///
/// let mut other = DisjointSets::new(4);
/// other.join(2, 0); // Another root, the same sets.
/// assert_eq!(sets, other);
/// ```
#[derive(Clone, Debug)]
pub struct DisjointSets {
    parent: Vec<usize>,
}

impl DisjointSets {
    /// Creates the numbers `0..len`, each in a set of its own. See [`DisjointSets`] for an example.
    #[must_use]
    pub fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
        }
    }

    /// Returns how many numbers there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.parent.len()
    }

    /// Returns whether there are no numbers.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.parent.is_empty()
    }

    /// Returns the root of the set `member` is in.
    ///
    /// It shortens the path it walks, so later calls are faster. See [`DisjointSets`] for an
    /// example.
    ///
    /// # Panics
    ///
    /// Panics if `member` is not below [`len`](Self::len).
    pub fn root(&mut self, mut member: usize) -> usize {
        while self.parent[member] != member {
            self.parent[member] = self.parent[self.parent[member]];
            member = self.parent[member];
        }
        member
    }

    /// The least member of each integer's set, by integer: the partition, without its forest.
    fn least_members(&self) -> Vec<usize> {
        let mut least = vec![usize::MAX; self.parent.len()];
        let roots: Vec<usize> = (0..self.parent.len())
            .map(|mut member| {
                while self.parent[member] != member {
                    member = self.parent[member];
                }
                member
            })
            .collect();
        for (member, &root) in roots.iter().enumerate() {
            least[root] = least[root].min(member);
        }
        roots.into_iter().map(|root| least[root]).collect()
    }

    /// Merges the set of `other` into the set of `keep`, whose root stays the root.
    ///
    /// See [`DisjointSets`] for an example.
    ///
    /// # Panics
    ///
    /// Panics if a number is not below [`len`](Self::len).
    pub fn join(&mut self, keep: usize, other: usize) {
        let (keep, other) = (self.root(keep), self.root(other));
        self.parent[other] = keep;
    }
}

impl PartialEq for DisjointSets {
    fn eq(&self, other: &Self) -> bool {
        self.least_members() == other.least_members()
    }
}

impl Eq for DisjointSets {}
