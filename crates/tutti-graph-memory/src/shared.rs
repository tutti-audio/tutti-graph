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

/// A [`Buffer`] that several threads use, each borrowing a range while the program runs.
///
/// It is like an `AtomicRefCell`, but for ranges. A range has any number of readers, or one
/// writer. A borrow never waits for another one to end.
///
/// First turn a range into a [`Region`] with [`region`](Self::region). Then borrow the region, as
/// often as you like. Make one with [`Buffer::into_shared`].
///
/// # Examples
///
/// ```
/// use std::alloc::Layout;
/// use tutti_graph_memory::Arena;
///
/// let mut arena = Arena::with_capacity(1024)?;
/// let allocation = arena.allocate(Layout::array::<f32>(128)?)?;
/// let shared = allocation.into_buffer::<f32>(128)?.into_shared([64]);
/// let (left, right) = (shared.region(0..64), shared.region(64..128));
///
/// // One thread writes each half.
/// std::thread::scope(|scope| {
///     scope.spawn(|| shared.borrow_mut(&left).fill(1.0));
///     scope.spawn(|| shared.borrow_mut(&right).fill(-1.0));
/// });
///
/// assert_eq!(shared.borrow(&left)[0], 1.0);
/// assert_eq!(shared.borrow(&right)[0], -1.0);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Pieces
///
/// The buffer is cut into pieces at its boundaries. A borrow takes every piece its range touches,
/// even if the range uses only part of one. So two ranges in one piece conflict.
///
/// # When a borrow is refused
///
/// A borrow that meets a conflicting one panics, as `RefCell` does, or fails with
/// [`try_borrow`](Self::try_borrow) and [`try_borrow_mut`](Self::try_borrow_mut).
///
/// A borrow may also fail while another borrow of the same piece is itself failing and giving back
/// what it took. A program whose borrows never conflict never sees this.
///
/// # Cost and ordering
///
/// A borrow allocates nothing and never waits for another to end. A mutable borrow takes one atomic
/// step for each piece. A shared borrow retries a step only while other shared borrows of that
/// piece change it at the same moment.
///
/// Ending a borrow publishes its writes (`Release`) to the next borrow of its pieces (`Acquire`).
///
/// # Threads
///
/// It is `Sync` when `T` is `Send` and `Sync`, and `Send` when `T` is `Send`. A buffer of values
/// that are not `Sync` cannot be shared between threads:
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

    /// Returns the number of values.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.buffer.len()
    }

    /// Returns whether there is no value.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    /// Returns the region of `range`, to borrow later.
    ///
    /// The pieces the range touches are found here, once. A borrow then searches nothing.
    ///
    /// # Panics
    ///
    /// Panics if `range` ends before it starts or past the end of the buffer.
    ///
    /// See [`SharedBuffer`] for an example.
    #[must_use]
    #[track_caller]
    pub fn region(&self, range: Range<usize>) -> Region {
        Region {
            buffer_id: self.id,
            pieces: self.claims.pieces(&range),
            range,
        }
    }

    /// Borrows a region to read.
    ///
    /// # Panics
    ///
    /// Panics if a piece the region touches is borrowed mutably, or if the region is of another
    /// buffer.
    ///
    /// See [`SharedBuffer`] for an example.
    #[track_caller]
    pub fn borrow(&self, region: &Region) -> Ref<'_, T> {
        self.try_borrow(region)
            .unwrap_or_else(|error| panic!("{error}"))
    }

    /// Borrows a region to read and write.
    ///
    /// # Panics
    ///
    /// Panics if a piece the region touches is borrowed at all, or if the region is of another
    /// buffer.
    ///
    /// See [`SharedBuffer`] for an example.
    #[track_caller]
    pub fn borrow_mut(&self, region: &Region) -> RefMut<'_, T> {
        self.try_borrow_mut(region)
            .unwrap_or_else(|error| panic!("{error}"))
    }

    /// Borrows a region to read, or returns an error instead of panicking.
    ///
    /// # Errors
    ///
    /// Returns [`BorrowError`] if a piece the region touches is borrowed mutably.
    ///
    /// # Panics
    ///
    /// Panics if the region is of another buffer.
    ///
    /// # Examples
    ///
    /// ```
    /// # use std::alloc::Layout;
    /// # use tutti_graph_memory::Arena;
    /// # let mut arena = Arena::with_capacity(1024)?;
    /// # let allocation = arena.allocate(Layout::array::<u8>(8)?)?;
    /// # let shared = allocation.into_buffer::<u8>(8)?.into_shared([]);
    /// let all = shared.region(0..8);
    /// let writing = shared.borrow_mut(&all);
    /// assert!(shared.try_borrow(&all).is_err());
    /// drop(writing);
    /// assert!(shared.try_borrow(&all).is_ok());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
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

    /// Borrows a region to read and write, or returns an error instead of panicking.
    ///
    /// # Errors
    ///
    /// Returns [`BorrowMutError`] if a piece the region touches is borrowed.
    ///
    /// # Panics
    ///
    /// Panics if the region is of another buffer.
    ///
    /// # Examples
    ///
    /// ```
    /// # use std::alloc::Layout;
    /// # use tutti_graph_memory::Arena;
    /// # let mut arena = Arena::with_capacity(1024)?;
    /// # let allocation = arena.allocate(Layout::array::<u8>(8)?)?;
    /// # let shared = allocation.into_buffer::<u8>(8)?.into_shared([]);
    /// let all = shared.region(0..8);
    /// let reading = shared.borrow(&all);
    /// // Readers block a writer.
    /// assert!(shared.try_borrow_mut(&all).is_err());
    /// assert!(shared.try_borrow(&all).is_ok());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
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

    /// Returns every value, to change, with no borrow to take.
    ///
    /// `&mut self` proves that no borrow is live.
    #[must_use]
    pub fn get_mut(&mut self) -> &mut [T] {
        self.buffer.as_mut_slice()
    }

    /// Returns the allocation the values are in, to ask which arena made it.
    #[must_use]
    pub const fn allocation(&self) -> &Allocation {
        self.buffer.allocation()
    }

    /// Turns it back into a [`Buffer`] with one owner.
    ///
    /// The values stay as they are.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::alloc::Layout;
    /// use tutti_graph_memory::Arena;
    ///
    /// let mut arena = Arena::with_capacity(1024)?;
    /// let allocation = arena.allocate(Layout::array::<u8>(4)?)?;
    /// let shared = allocation.into_buffer::<u8>(4)?.into_shared([2]);
    /// shared.borrow_mut(&shared.region(2..4)).fill(7);
    ///
    /// let buffer = shared.into_buffer();
    /// assert_eq!(buffer.as_slice(), [0, 0, 7, 7]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn into_buffer(self) -> Buffer<T> {
        self.buffer
    }

    /// The values of `range`, which a live claim of its pieces covers.
    fn range_ptr(&self, range: &Range<usize>) -> *mut T {
        // SAFETY: `range` is that of a `Region` of this buffer (`assert_own_region`), whose
        // `Claims::pieces` checked that it is within the buffer's `len` values, so the offset stays
        // inside the buffer's range.
        unsafe { self.buffer.as_mut_ptr().add(range.start) }
    }
}

/// A range of a [`SharedBuffer`], found once by [`SharedBuffer::region`].
///
/// Borrow it from the buffer that made it. A borrow from another buffer panics.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Region {
    buffer_id: u64,
    range: Range<usize>,
    pieces: PieceRange,
}

impl Region {
    /// Returns the range of positions the region covers.
    #[must_use]
    pub const fn range(&self) -> &Range<usize> {
        &self.range
    }

    /// Returns the number of values the region covers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.range.len()
    }

    /// Returns whether the region covers no value.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.range.is_empty()
    }
}

/// A shared borrow of a range, which reads as `&[T]` and ends when dropped.
pub struct Ref<'a, T> {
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

impl<T> Drop for Ref<'_, T> {
    fn drop(&mut self) {
        self.shared.claims.release_read(self.pieces.clone());
    }
}

impl<T: Zeroable + Copy + fmt::Debug> fmt::Debug for Ref<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

/// A mutable borrow of a range, which reads and writes as `&mut [T]`.
///
/// It ends when dropped, and then its writes are visible to the next borrow.
pub struct RefMut<'a, T> {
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

impl<T> Drop for RefMut<'_, T> {
    fn drop(&mut self) {
        self.shared.claims.release_write(self.pieces.clone());
    }
}

impl<T: Zeroable + Copy + fmt::Debug> fmt::Debug for RefMut<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

/// Why [`SharedBuffer::try_borrow`] failed: the range meets one that is borrowed mutably.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Hash)]
#[error("the range {range:?} meets a range that is mutably borrowed")]
pub struct BorrowError {
    /// The range asked for.
    pub range: Range<usize>,
}

/// Why [`SharedBuffer::try_borrow_mut`] failed: the range meets one that is borrowed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Hash)]
#[error("the range {range:?} meets a range that is borrowed")]
pub struct BorrowMutError {
    /// The range asked for.
    pub range: Range<usize>,
}
