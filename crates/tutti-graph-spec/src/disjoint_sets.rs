//! [`DisjointSets`], the union-find forest a compile and its verifier join in-place ports with.

/// A partition of the integers `0..len` into sets, each named by one member, its root.
///
/// Every integer starts in a set of its own. [`join`](Self::join) merges two sets, and
/// [`root`](Self::root) names the set an integer is in, halving the path it walks so later calls are
/// shorter. The forest is built on the control side and never grows.
///
/// A method that takes an integer panics when it is not below [`len`](Self::len).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisjointSets {
    parent: Vec<usize>,
}

impl DisjointSets {
    /// The integers `0..len`, each in a set of its own.
    #[must_use]
    pub fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
        }
    }

    /// How many integers the sets hold.
    #[must_use]
    pub fn len(&self) -> usize {
        self.parent.len()
    }

    /// Whether the sets hold no integer.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.parent.is_empty()
    }

    /// The root of the set `member` is in.
    pub fn root(&mut self, mut member: usize) -> usize {
        while self.parent[member] != member {
            self.parent[member] = self.parent[self.parent[member]];
            member = self.parent[member];
        }
        member
    }

    /// Merges the set `other` is in into the set `keep` is in, whose root stays the root.
    pub fn join(&mut self, keep: usize, other: usize) {
        let (keep, other) = (self.root(keep), self.root(other));
        self.parent[other] = keep;
    }
}
