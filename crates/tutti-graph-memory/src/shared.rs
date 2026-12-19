//! [`SharedBuffer`], a buffer that threads borrow by range, and its borrows.

use crate::arena::Allocation;
use crate::buffer::Buffer;
use crate::claims::{Claims, Pieces};
use bytemuck::Zeroable;
use core::fmt;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut, Range};

/// A [`Buffer`] that threads borrow by range at run time, the way an `AtomicRefCell` borrows a
/// whole value.
///
/// It is cut at the boundaries it was made with, and a borrow takes every piece its range meets: a
/// range has any number of shared borrows or one mutable borrow. A borrow never waits for another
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

    /// Borrows `range` to read.
    ///
    /// # Panics
    ///
    /// If a mutable borrow of a piece `range` meets is live, and if `range` is not within the
    /// buffer.
    #[track_caller]
    pub fn borrow(&self, range: Range<usize>) -> Ref<'_, T> {
        self.try_borrow(range)
            .unwrap_or_else(|error| panic!("{error}"))
    }

    /// Borrows `range` to read and write.
    ///
    /// # Panics
    ///
    /// If any borrow of a piece `range` meets is live, and if `range` is not within the buffer.
    #[track_caller]
    pub fn borrow_mut(&self, range: Range<usize>) -> RefMut<'_, T> {
        self.try_borrow_mut(range)
            .unwrap_or_else(|error| panic!("{error}"))
    }

    /// Borrows `range` to read, or refuses when a mutable borrow of a piece it meets is live.
    ///
    /// # Errors
    ///
    /// [`BorrowError`] when a piece `range` meets is mutably borrowed.
    ///
    /// # Panics
    ///
    /// If `range` is not within the buffer.
    pub fn try_borrow(&self, range: Range<usize>) -> Result<Ref<'_, T>, BorrowError> {
        let pieces = self.claims.read(&range).ok_or(BorrowError {
            range: range.clone(),
        })?;
        Ok(Ref {
            shared: self,
            pieces,
            range,
        })
    }

    /// Borrows `range` to read and write, or refuses when a borrow of a piece it meets is live.
    ///
    /// # Errors
    ///
    /// [`BorrowMutError`] when a piece `range` meets is borrowed.
    ///
    /// # Panics
    ///
    /// If `range` is not within the buffer.
    pub fn try_borrow_mut(&self, range: Range<usize>) -> Result<RefMut<'_, T>, BorrowMutError> {
        let pieces = self.claims.write(&range).ok_or(BorrowMutError {
            range: range.clone(),
        })?;
        Ok(RefMut {
            shared: self,
            pieces,
            range,
            exclusive: PhantomData,
        })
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
    fn values(&self, range: &Range<usize>) -> *mut T {
        // SAFETY: the claim table checked that `range` is within the buffer's `len` values.
        unsafe { self.buffer.first().add(range.start) }
    }
}

/// A shared borrow of a range of a [`SharedBuffer`]: it reads as `&[T]` and ends when dropped.
pub struct Ref<'a, T: Zeroable + Copy> {
    shared: &'a SharedBuffer<T>,
    pieces: Pieces,
    range: Range<usize>,
}

impl<T: Zeroable + Copy> Deref for Ref<'_, T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        // SAFETY: this borrow holds a read of every piece its range meets, so no `&mut` to any of
        // its values is live until it ends; the values are valid `T`s, as in `Buffer::as_slice`.
        unsafe { core::slice::from_raw_parts(self.shared.values(&self.range), self.range.len()) }
    }
}

impl<T: Zeroable + Copy> Drop for Ref<'_, T> {
    fn drop(&mut self) {
        self.shared.claims.give_up_reads(self.pieces.clone());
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
    pieces: Pieces,
    range: Range<usize>,
    /// `Sync` only when `T` is, as `&mut [T]` is.
    exclusive: PhantomData<&'a mut [T]>,
}

impl<T: Zeroable + Copy> Deref for RefMut<'_, T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        // SAFETY: as for `deref_mut`; `&self` gives out only a shared view.
        unsafe { core::slice::from_raw_parts(self.shared.values(&self.range), self.range.len()) }
    }
}

impl<T: Zeroable + Copy> DerefMut for RefMut<'_, T> {
    fn deref_mut(&mut self) -> &mut [T] {
        // SAFETY: this borrow holds the write of every piece its range meets, so no other view of
        // its values is live until it ends, and `&mut self` makes this the only one from it.
        unsafe {
            core::slice::from_raw_parts_mut(self.shared.values(&self.range), self.range.len())
        }
    }
}

impl<T: Zeroable + Copy> Drop for RefMut<'_, T> {
    fn drop(&mut self) {
        self.shared.claims.give_up_write(self.pieces.clone());
    }
}

impl<T: Zeroable + Copy + fmt::Debug> fmt::Debug for RefMut<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

/// Why [`SharedBuffer::try_borrow`] refused: a piece of the range is mutably borrowed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the range {range:?} meets a range that is mutably borrowed")]
pub struct BorrowError {
    /// The range asked for.
    pub range: Range<usize>,
}

/// Why [`SharedBuffer::try_borrow_mut`] refused: a piece of the range is borrowed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the range {range:?} meets a range that is borrowed")]
pub struct BorrowMutError {
    /// The range asked for.
    pub range: Range<usize>,
}
