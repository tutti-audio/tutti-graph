//! [`SharedBuffer`], a buffer that threads borrow by range, and its borrows.

use crate::arena::Allocation;
use crate::buffer::Buffer;
use crate::claims::{Claims, PieceRange};
use bytemuck::Zeroable;
use core::fmt;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut, Range};
use std::sync::atomic::{AtomicU64, Ordering};

/// The number of the next buffer, so a [`Region`] knows the buffer that made it.
static NEXT_BUFFER: AtomicU64 = AtomicU64::new(0);

/// A [`Buffer`] that threads borrow by range at run time, the way an `AtomicRefCell` borrows a
/// whole value.
///
/// It is cut at the boundaries it was made with. A range is resolved once to a [`Region`] by
/// [`region`](Self::region), which finds the pieces the range meets; a borrow of the region takes
/// every one of them, and looks nothing up. A region has any number of shared borrows or one
/// mutable borrow. A borrow never waits for another
/// to end. One that meets a conflicting borrow panics, as `RefCell` does, or is refused by
/// [`try_borrow`](Self::try_borrow) and [`try_borrow_mut`](Self::try_borrow_mut). A borrow is also
/// refused while another borrow of a piece it meets is being refused and gives back what it took,
/// so a program whose borrows never conflict sees no refusal. Ending a borrow publishes its writes
/// to the next borrow of its pieces.
///
/// It is `Sync` when `T` is `Send` and `Sync`, and `Send` when `T` is `Send`. A buffer of values
/// that are not `Sync` is not shared between threads:
///
/// ```compile_fail,E0277
/// # use std::alloc::Layout;
/// # use tutti_graph_memory::Arena;
/// #[derive(Clone, Copy, bytemuck::Zeroable)]
/// struct SendOnly(*const u8);
/// // SAFETY: a value moved to another thread is read only there.
/// unsafe impl Send for SendOnly {}
///
/// fn sync<T: Sync>(_: &T) {}
/// let mut arena = Arena::with_capacity(1024).unwrap();
/// let allocation = arena.allocate(Layout::new::<SendOnly>()).unwrap();
/// sync(&allocation.into_buffer::<SendOnly>(1).into_shared([]));
/// ```
pub struct SharedBuffer<T> {
    buffer: Buffer<T>,
    claims: Claims,
    /// Tells a [`Region`] of this buffer from one of another.
    id: u64,
    /// Neither `Send` nor `Sync` by itself: the impls below say when it is.
    unshared: PhantomData<*mut T>,
}

// SAFETY: moving the buffer moves the values it owns, as moving a `Box<[T]>` does.
unsafe impl<T: Send> Send for SharedBuffer<T> {}
// SAFETY: a shared reference hands out `&[T]` to several threads, which needs `T: Sync`, and
// `&mut [T]` to one thread at a time, which moves access to the values between threads and needs
// `T: Send`; the claim table keeps the two apart, as `AtomicRefCell` does.
unsafe impl<T: Send + Sync> Sync for SharedBuffer<T> {}

impl<T> fmt::Debug for SharedBuffer<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedBuffer")
            .field("buffer", &self.buffer)
            .finish_non_exhaustive()
    }
}

impl<T: Zeroable + Copy> SharedBuffer<T> {
    pub(crate) fn new(buffer: Buffer<T>, boundaries: impl IntoIterator<Item = usize>) -> Self {
        let claims = Claims::new(buffer.len(), boundaries);
        Self {
            buffer,
            claims,
            id: NEXT_BUFFER.fetch_add(1, Ordering::Relaxed),
            unshared: PhantomData,
        }
    }

    /// The number of values.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.buffer.len()
    }

    /// Whether there is no value.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    /// The region of `range`: the range and the pieces it meets, found once, to borrow many times.
    ///
    /// # Panics
    ///
    /// If `range` is not within the buffer.
    #[must_use]
    #[track_caller]
    pub fn region(&self, range: Range<usize>) -> Region {
        Region {
            buffer_id: self.id,
            pieces: self.claims.pieces(&range),
            range,
        }
    }

    /// Borrows `region` to read.
    ///
    /// # Panics
    ///
    /// If a mutable borrow of a piece `region` meets is live, and if `region` is of another buffer.
    #[track_caller]
    pub fn borrow(&self, region: &Region) -> Ref<'_, T> {
        self.try_borrow(region)
            .unwrap_or_else(|error| panic!("{error}"))
    }

    /// Borrows `region` to read and write.
    ///
    /// # Panics
    ///
    /// If any borrow of a piece `region` meets is live, and if `region` is of another buffer.
    #[track_caller]
    pub fn borrow_mut(&self, region: &Region) -> RefMut<'_, T> {
        self.try_borrow_mut(region)
            .unwrap_or_else(|error| panic!("{error}"))
    }

    /// Borrows `region` to read, or refuses when a mutable borrow of a piece it meets is live.
    ///
    /// # Errors
    ///
    /// [`BorrowError`] when a piece `region` meets is mutably borrowed.
    ///
    /// # Panics
    ///
    /// If `region` is of another buffer.
    #[track_caller]
    pub fn try_borrow(&self, region: &Region) -> Result<Ref<'_, T>, BorrowError> {
        self.assert_own_region(region);
        let pieces = self
            .claims
            .claim_read(&region.pieces)
            .ok_or_else(|| BorrowError {
                range: region.range.clone(),
            })?;
        Ok(Ref {
            shared: self,
            pieces,
            range: region.range.clone(),
        })
    }

    /// Borrows `region` to read and write, or refuses when a borrow of a piece it meets is live.
    ///
    /// # Errors
    ///
    /// [`BorrowMutError`] when a piece `region` meets is borrowed.
    ///
    /// # Panics
    ///
    /// If `region` is of another buffer.
    #[track_caller]
    pub fn try_borrow_mut(&self, region: &Region) -> Result<RefMut<'_, T>, BorrowMutError> {
        self.assert_own_region(region);
        let pieces = self
            .claims
            .claim_write(&region.pieces)
            .ok_or_else(|| BorrowMutError {
                range: region.range.clone(),
            })?;
        Ok(RefMut {
            shared: self,
            pieces,
            range: region.range.clone(),
            exclusive: PhantomData,
        })
    }

    /// Panics if `region` is of another buffer: its pieces and range would not be this buffer's.
    #[track_caller]
    fn assert_own_region(&self, region: &Region) {
        assert_eq!(
            region.buffer_id, self.id,
            "the region {:?} is of another buffer",
            region.range
        );
    }

    /// Every value, to change, with no borrow: `&mut self` is proof that none is live.
    #[must_use]
    pub fn get_mut(&mut self) -> &mut [T] {
        self.buffer.as_mut_slice()
    }

    /// The allocation the values are in, to ask which memory made it.
    #[must_use]
    pub const fn allocation(&self) -> &Allocation {
        self.buffer.allocation()
    }

    /// The buffer back, unshared. No borrow is live, as each borrows `self`.
    pub fn into_buffer(self) -> Buffer<T> {
        self.buffer
    }

    /// The values of `range`, which a live claim of its pieces covers.
    fn range_ptr(&self, range: &Range<usize>) -> *mut T {
        // SAFETY: the claim table checked that `range` is within the buffer's `len` values.
        unsafe { self.buffer.as_mut_ptr().add(range.start) }
    }
}

/// A range of a [`SharedBuffer`] and the pieces of it that the range meets, found once by
/// [`SharedBuffer::region`]: a borrow of it searches nothing.
///
/// It is of the buffer that made it, and a borrow of another buffer panics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Region {
    buffer_id: u64,
    range: Range<usize>,
    pieces: PieceRange,
}

impl Region {
    /// The values the region covers.
    #[must_use]
    pub const fn range(&self) -> &Range<usize> {
        &self.range
    }

    /// The number of values the region covers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.range.len()
    }

    /// Whether the region covers no value.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.range.is_empty()
    }
}

/// A shared borrow of a range of a [`SharedBuffer`]: it reads as `&[T]` and ends when dropped.
pub struct Ref<'a, T: Zeroable + Copy> {
    shared: &'a SharedBuffer<T>,
    pieces: PieceRange,
    range: Range<usize>,
}

impl<T: Zeroable + Copy> Deref for Ref<'_, T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        // SAFETY: this borrow holds a read of every piece its range meets, so no `&mut` to any of
        // its values is live until it ends; the values are valid `T`s, as in `Buffer::as_slice`.
        unsafe { core::slice::from_raw_parts(self.shared.range_ptr(&self.range), self.range.len()) }
    }
}

impl<T: Zeroable + Copy> Drop for Ref<'_, T> {
    fn drop(&mut self) {
        self.shared.claims.release_read(self.pieces.clone());
    }
}

impl<T: Zeroable + Copy + fmt::Debug> fmt::Debug for Ref<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

/// A mutable borrow of a range of a [`SharedBuffer`]: it reads and writes as `&mut [T]` and ends,
/// publishing its writes, when dropped.
pub struct RefMut<'a, T: Zeroable + Copy> {
    shared: &'a SharedBuffer<T>,
    pieces: PieceRange,
    range: Range<usize>,
    /// `Sync` only when `T` is, as `&mut [T]` is.
    exclusive: PhantomData<&'a mut [T]>,
}

impl<T: Zeroable + Copy> Deref for RefMut<'_, T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        // SAFETY: as for `deref_mut`; `&self` gives out only a shared view.
        unsafe { core::slice::from_raw_parts(self.shared.range_ptr(&self.range), self.range.len()) }
    }
}

impl<T: Zeroable + Copy> DerefMut for RefMut<'_, T> {
    fn deref_mut(&mut self) -> &mut [T] {
        // SAFETY: this borrow holds the write of every piece its range meets, so no other view of
        // its values is live until it ends, and `&mut self` makes this the only one from it.
        unsafe {
            core::slice::from_raw_parts_mut(self.shared.range_ptr(&self.range), self.range.len())
        }
    }
}

impl<T: Zeroable + Copy> Drop for RefMut<'_, T> {
    fn drop(&mut self) {
        self.shared.claims.release_write(self.pieces.clone());
    }
}

impl<T: Zeroable + Copy + fmt::Debug> fmt::Debug for RefMut<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

/// Why [`SharedBuffer::try_borrow`] refused: a piece of the region is mutably borrowed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the range {range:?} meets a range that is mutably borrowed")]
pub struct BorrowError {
    /// The range of the region asked for.
    pub range: Range<usize>,
}

/// Why [`SharedBuffer::try_borrow_mut`] refused: a piece of the region is borrowed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the range {range:?} meets a range that is borrowed")]
pub struct BorrowMutError {
    /// The range of the region asked for.
    pub range: Range<usize>,
}
