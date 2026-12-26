//! The claim table of a shared buffer: which of its pieces are borrowed, and how.
//!
//! The buffer is cut into pieces at the boundaries it was given; a range's pieces are looked up
//! once, and a claim takes every piece of them. A piece is free, borrowed by one writer, or
//! borrowed by any number of readers. Taking a piece is an `Acquire` and giving it up a `Release`,
//! so a claim sees every write of the claims of its pieces that ended before it. A claim never
//! waits: one that meets a conflicting piece gives back what it took and is refused.

use crate::sync::{AtomicU32, Ordering};
use core::ops::Range;

/// The state of a piece a writer holds.
const WRITER: u32 = u32::MAX;

/// The pieces of a buffer of `len` values and the state of each.
#[derive(Debug)]
pub(crate) struct Claims {
    /// The first position of each piece, ascending, with the length as the last entry.
    bounds: Box<[usize]>,
    /// The number of values.
    len: usize,
    /// For each piece: 0 if free, `WRITER` if a writer holds it, else its number of readers.
    states: Box<[AtomicU32]>,
}

/// The pieces a claim holds, by index: given back to the claim table when the claim ends.
pub(crate) type PieceRange = Range<usize>;

impl Claims {
    /// The pieces of `len` values cut at `boundaries`.
    ///
    /// # Panics
    ///
    /// If a boundary is past `len`.
    pub(crate) fn new(len: usize, boundaries: impl IntoIterator<Item = usize>) -> Self {
        let mut bounds: Vec<usize> = boundaries.into_iter().chain([0, len]).collect();
        assert!(
            bounds.iter().all(|&bound| bound <= len),
            "a boundary is past the {len} values of the buffer"
        );
        bounds.sort_unstable();
        bounds.dedup();
        let states = (1..bounds.len()).map(|_| AtomicU32::new(0)).collect();
        Self {
            bounds: bounds.into(),
            states,
            len,
        }
    }

    /// The pieces `range` meets.
    ///
    /// # Panics
    ///
    /// If `range` ends before it starts or past the last value.
    pub(crate) fn pieces(&self, range: &Range<usize>) -> PieceRange {
        let len = self.len;
        assert!(
            range.start <= range.end && range.end <= len,
            "the range {range:?} is not within the {len} values of the buffer"
        );
        if range.is_empty() {
            return 0..0;
        }
        // The piece that holds `start`, and the one past the piece that holds `end - 1`.
        let first = self.bounds.partition_point(|&bound| bound <= range.start) - 1;
        let past = self.bounds.partition_point(|&bound| bound < range.end);
        first..past
    }

    /// Takes `pieces` for reading, or `None`, having taken nothing, when a writer holds one of
    /// them.
    pub(crate) fn claim_read(&self, pieces: &PieceRange) -> Option<PieceRange> {
        let pieces = pieces.clone();
        for piece in pieces.clone() {
            let state = &self.states[piece];
            let mut seen = state.load(Ordering::Relaxed);
            loop {
                // A writer, or a count of readers one short of the writer's mark.
                if seen >= WRITER - 1 {
                    self.release_read(pieces.start..piece);
                    return None;
                }
                match state.compare_exchange_weak(
                    seen,
                    seen + 1,
                    Ordering::Acquire,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break,
                    Err(now) => seen = now,
                }
            }
        }
        Some(pieces)
    }

    /// Takes `pieces` for writing, or `None`, having taken nothing, when any of them is borrowed.
    pub(crate) fn claim_write(&self, pieces: &PieceRange) -> Option<PieceRange> {
        let pieces = pieces.clone();
        for piece in pieces.clone() {
            if self.states[piece]
                .compare_exchange(0, WRITER, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
            {
                self.release_write(pieces.start..piece);
                return None;
            }
        }
        Some(pieces)
    }

    /// Gives up a read of `pieces`, publishing nothing it did not see.
    pub(crate) fn release_read(&self, pieces: PieceRange) {
        for piece in pieces {
            self.states[piece].fetch_sub(1, Ordering::Release);
        }
    }

    /// Gives up a write of `pieces`, publishing what it wrote to the next claim of each.
    pub(crate) fn release_write(&self, pieces: PieceRange) {
        for piece in pieces {
            self.states[piece].store(0, Ordering::Release);
        }
    }
}

#[cfg(all(test, loom))]
mod models {
    //! The loom models of the claim table. The data are loom `UnsafeCell`s beside the table: loom
    //! tracks every access to them and fails a model where two accesses, one a write, are not
    //! ordered by happens-before, so the claims' own `Acquire` and `Release` must order every
    //! access a borrow makes: weakening any of them to `Relaxed` makes a model fail.
    //!
    //! Run with `cargo --config 'build.rustflags=["--cfg=loom"]' test -p tutti-graph-memory
    //! --release --lib`.

    use super::{Claims, PieceRange};
    use core::ops::Range;
    use loom::cell::UnsafeCell;
    use loom::sync::Arc;
    use loom::sync::atomic::{AtomicU32, Ordering};
    use std::sync::atomic::{AtomicBool as StdBool, Ordering as StdOrdering};

    /// Eight values cut at the boundaries a model gives, with their claim table: the shape of a
    /// shared buffer, whose values a claim of their pieces covers.
    struct Shared {
        claims: Claims,
        values: [UnsafeCell<u32>; 8],
    }

    // SAFETY: the values are read and written only under a claim of their pieces, which is what
    // the models check; loom fails any access the claims do not order.
    unsafe impl Sync for Shared {}

    impl Shared {
        fn new(boundaries: impl IntoIterator<Item = usize>) -> Arc<Self> {
            Arc::new(Self {
                claims: Claims::new(8, boundaries),
                values: core::array::from_fn(|_| UnsafeCell::new(0)),
            })
        }

        /// The values of `range`, which the caller's claim covers.
        fn read(&self, range: Range<usize>) -> Vec<u32> {
            self.values[range]
                .iter()
                // SAFETY: the caller holds a claim of the range; loom checks the order.
                .map(|value| value.with(|value| unsafe { *value }))
                .collect()
        }

        /// Writes `to` over `range`, which the caller's write claim covers.
        fn write(&self, range: Range<usize>, to: u32) {
            for value in &self.values[range] {
                // SAFETY: the caller holds a write claim of the range; loom checks the order.
                value.with_mut(|value| unsafe { *value = to });
            }
        }

        /// Takes `range`, reading or writing, or `None`.
        fn claim(&self, range: &Range<usize>, reading: bool) -> Option<PieceRange> {
            let pieces = self.claims.pieces(range);
            if reading {
                self.claims.claim_read(&pieces)
            } else {
                self.claims.claim_write(&pieces)
            }
        }

        fn release(&self, pieces: PieceRange, reading: bool) {
            if reading {
                self.claims.release_read(pieces);
            } else {
                self.claims.release_write(pieces);
            }
        }
    }

    fn check_bounded(preemptions: usize, model: impl Fn() + Sync + Send + 'static) {
        let mut builder = loom::model::Builder::new();
        builder.preemption_bound = Some(preemptions);
        builder.check(model);
    }

    /// Two threads write disjoint ranges: both are granted, and a reader of the whole buffer that
    /// learns of their end only through a `Relaxed` counter, which orders nothing, sees both
    /// writes. The writers' `Release` on giving up and the reader's `Acquire` on taking are the
    /// only order between them.
    #[test]
    fn two_writers_of_disjoint_ranges_are_both_granted_and_a_later_reader_sees_both() {
        check_bounded(2, || {
            let shared = Shared::new([0, 4, 8]);
            let done = Arc::new(AtomicU32::new(0));
            let handles: Vec<_> = [(0..4, 1), (4..8, 2)]
                .into_iter()
                .map(|(range, id)| {
                    let (shared, done) = (Arc::clone(&shared), Arc::clone(&done));
                    loom::thread::spawn(move || {
                        let pieces = shared
                            .claims
                            .claim_write(&shared.claims.pieces(&range))
                            .expect("disjoint writes");
                        shared.write(range, id);
                        shared.claims.release_write(pieces);
                        done.fetch_add(1, Ordering::Relaxed);
                    })
                })
                .collect();
            // A read may still meet a writer's piece before the writer gives it up: it is
            // refused, and asked again.
            let pieces = loop {
                if done.load(Ordering::Relaxed) == 2
                    && let Some(pieces) = shared.claims.claim_read(&shared.claims.pieces(&(0..8)))
                {
                    break pieces;
                }
                loom::thread::yield_now();
            };
            assert_eq!(shared.read(0..8), [1, 1, 1, 1, 2, 2, 2, 2]);
            shared.claims.release_read(pieces);
            for handle in handles {
                handle.join().unwrap();
            }
        });
    }

    /// Two threads claim ranges that meet: a claim that meets the other's is refused and the one
    /// that claimed first goes on, so the two are never granted together, and loom fails the
    /// model if their accesses to the overlap race. Where one claim follows the other's end it
    /// sees all of the other's writes. Both results, a refusal and one claim after the other,
    /// are reached.
    fn check_claims_that_meet(first_reads: bool) {
        let reached = std::sync::Arc::new([StdBool::new(false), StdBool::new(false)]);
        let seen = std::sync::Arc::clone(&reached);
        loom::model(move || {
            let shared = Shared::new([0, 2, 6, 8]);
            let granted = Arc::new(AtomicU32::new(0));
            let handles: Vec<_> = [(1, 0..6, first_reads), (2, 2..8, false)]
                .into_iter()
                .map(|(id, range, reading)| {
                    let (shared, granted) = (Arc::clone(&shared), Arc::clone(&granted));
                    loom::thread::spawn(move || {
                        let Some(pieces) = shared.claim(&range, reading) else {
                            return;
                        };
                        granted.fetch_add(1, Ordering::Relaxed);
                        let before = shared.read(2..6);
                        assert!(
                            before.iter().all(|&value| value == before[0]),
                            "a claim saw part of an earlier write"
                        );
                        if !reading {
                            shared.write(2..6, id);
                            loom::thread::yield_now();
                            assert_eq!(shared.read(2..6), [id; 4]);
                        }
                        shared.release(pieces, reading);
                    })
                })
                .collect();
            for handle in handles {
                handle.join().unwrap();
            }
            match granted.load(Ordering::Relaxed) {
                2 => seen[1].store(true, StdOrdering::Relaxed),
                1 => seen[0].store(true, StdOrdering::Relaxed),
                other => panic!("{other} claims granted: the first is never refused"),
            }
        });
        assert!(
            reached[0].load(StdOrdering::Relaxed),
            "no execution refused a claim"
        );
        assert!(
            reached[1].load(StdOrdering::Relaxed),
            "no execution followed one claim with the other"
        );
    }

    #[test]
    fn two_writers_of_ranges_that_meet_are_never_granted_together() {
        check_claims_that_meet(false);
    }

    #[test]
    fn a_reader_and_a_writer_of_ranges_that_meet_are_never_granted_together() {
        check_claims_that_meet(true);
    }

    /// Two readers of ranges that meet share their pieces, and a writer of the whole buffer that
    /// starts once both hold them, learning of it through a `Relaxed` counter that orders
    /// nothing, is granted only after both give up, and writes after their reads: their `Release`
    /// on giving up orders the reads before its writes.
    #[test]
    fn readers_share_a_piece_and_a_later_writer_writes_after_their_reads() {
        check_bounded(2, || {
            let shared = Shared::new([0, 4, 8]);
            let claimed = Arc::new(AtomicU32::new(0));
            let handles: Vec<_> = [0..6, 2..8]
                .into_iter()
                .map(|range| {
                    let (shared, claimed) = (Arc::clone(&shared), Arc::clone(&claimed));
                    loom::thread::spawn(move || {
                        let pieces = shared
                            .claims
                            .claim_read(&shared.claims.pieces(&range))
                            .expect("readers share");
                        claimed.fetch_add(1, Ordering::Relaxed);
                        let _ = shared.read(range);
                        shared.claims.release_read(pieces);
                    })
                })
                .collect();
            while claimed.load(Ordering::Relaxed) < 2 {
                loom::thread::yield_now();
            }
            let pieces = loop {
                if let Some(pieces) = shared.claims.claim_write(&shared.claims.pieces(&(0..8))) {
                    break pieces;
                }
                loom::thread::yield_now();
            };
            shared.write(0..8, 9);
            shared.claims.release_write(pieces);
            for handle in handles {
                handle.join().unwrap();
            }
        });
    }
}
