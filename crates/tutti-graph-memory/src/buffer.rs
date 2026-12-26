//! [`Buffer`], a range of an arena as values of one type, with one owner.

use crate::arena::{Allocation, UNIT};
use crate::shared::SharedBuffer;
use bytemuck::Zeroable;
use core::fmt;
use core::marker::PhantomData;

/// A range of an arena as `len` values of `T`, with one owner.
///
/// It reads and writes like a `Box<[T]>`, with no check at run time. Make one with
/// [`Allocation::into_buffer`], which gives zeros, and get the allocation back with
/// [`into_allocation`](Self::into_allocation). To use it from several threads, turn it into a
/// [`SharedBuffer`] with [`into_shared`](Self::into_shared).
///
/// It is `Send` and `Sync` when `T` is.
///
/// `T` must be `Copy` and `Zeroable`, so that zeros are a valid value and nothing needs dropping.
///
/// # Examples
///
/// ```
/// use std::alloc::Layout;
/// use tutti_graph_memory::Arena;
///
/// let mut arena = Arena::with_capacity(1024)?;
/// let allocation = arena.allocate(Layout::array::<i16>(4)?)?;
/// let mut buffer = allocation.into_buffer::<i16>(4)?;
/// for (index, value) in (&mut buffer).into_iter().enumerate() {
///     *value = index as i16;
/// }
/// assert_eq!(buffer.as_slice(), [0, 1, 2, 3]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Alignment
///
/// A `T` aligned to more than a [`UNIT`] does not compile:
///
/// ```compile_fail,E0080
/// # use std::alloc::Layout;
/// # use tutti_graph_memory::Arena;
/// #[derive(Clone, Copy, bytemuck::Zeroable)]
/// #[repr(align(128))]
/// struct Wide(u8);
///
/// let mut arena = Arena::with_capacity(1024).unwrap();
/// let allocation = arena.allocate(Layout::new::<u8>()).unwrap();
/// let _ = allocation.into_buffer::<Wide>(1);
/// ```
///
/// One aligned to a unit does:
///
/// ```
/// # use std::alloc::Layout;
/// # use tutti_graph_memory::Arena;
/// #[derive(Clone, Copy, bytemuck::Zeroable)]
/// #[repr(align(64))]
/// struct Line(u8);
///
/// let mut arena = Arena::with_capacity(1024).unwrap();
/// let allocation = arena.allocate(Layout::new::<Line>()).unwrap();
/// let _ = allocation.into_buffer::<Line>(1);
/// ```
///
/// # Threads
///
/// A buffer of values that are not `Send` is not `Send`:
///
/// ```compile_fail,E0277
/// # use std::alloc::Layout;
/// # use tutti_graph_memory::{Arena, Buffer};
/// #[derive(Clone, Copy, bytemuck::Zeroable)]
/// struct Pointer(*const u8);
///
/// fn send<T: Send>(_: T) {}
/// let mut arena = Arena::with_capacity(1024).unwrap();
/// let allocation = arena.allocate(Layout::new::<Pointer>()).unwrap();
/// send(allocation.into_buffer::<Pointer>(1));
/// ```
pub struct Buffer<T> {
    allocation: Allocation,
    len: usize,
    values: PhantomData<T>,
}

impl<T: Zeroable + Copy> AsRef<[T]> for Buffer<T> {
    fn as_ref(&self) -> &[T] {
        self.as_slice()
    }
}

impl<T: Zeroable + Copy> AsMut<[T]> for Buffer<T> {
    fn as_mut(&mut self) -> &mut [T] {
        self.as_mut_slice()
    }
}

impl<'a, T: Zeroable + Copy> IntoIterator for &'a Buffer<T> {
    type Item = &'a T;
    type IntoIter = core::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.as_slice().iter()
    }
}

impl<'a, T: Zeroable + Copy> IntoIterator for &'a mut Buffer<T> {
    type Item = &'a mut T;
    type IntoIter = core::slice::IterMut<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.as_mut_slice().iter_mut()
    }
}

impl<T> fmt::Debug for Buffer<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Buffer")
            .field("allocation", &self.allocation)
            .field("len", &self.len)
            .finish()
    }
}

impl<T: Zeroable + Copy> Buffer<T> {
    /// `len` values of `T` over `allocation`, which holds them and whose bytes are each a valid
    /// `T`: zeros, or values of `T` a buffer over it wrote.
    pub(crate) const fn new(allocation: Allocation, len: usize) -> Self {
        const {
            assert!(
                align_of::<T>() <= UNIT,
                "a buffer holds values aligned up to a unit"
            )
        };
        Self {
            allocation,
            len,
            values: PhantomData,
        }
    }

    /// Returns the number of values.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns whether there is no value.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the values.
    #[must_use]
    pub fn as_slice(&self) -> &[T] {
        // SAFETY: the range starts on a unit, which `new` checked is aligned for `T`, holds `len`
        // values of `T` (checked by `Allocation::into_buffer`), each a valid `T` (zeros, which
        // `Zeroable` makes a value, or a `T` written through this buffer). This buffer owns the
        // range alone, and `&self` keeps it from being written while the slice lives.
        unsafe { core::slice::from_raw_parts(self.as_mut_ptr(), self.len) }
    }

    /// Returns the values, to change.
    #[must_use]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        // SAFETY: as for `as_slice`, and `&mut self` makes this the only view of the range.
        unsafe { core::slice::from_raw_parts_mut(self.as_mut_ptr(), self.len) }
    }

    /// Returns the allocation the values are in, to ask which arena made it.
    #[must_use]
    pub const fn allocation(&self) -> &Allocation {
        &self.allocation
    }

    /// Returns the allocation, to free it or to use it for values of another type.
    ///
    /// The next buffer made from it is zeroed first.
    ///
    /// # Examples
    ///
    /// The same eight bytes, first as two `i32`s and then as eight `u8`s:
    ///
    /// ```
    /// use std::alloc::Layout;
    /// use tutti_graph_memory::Arena;
    ///
    /// let mut arena = Arena::with_capacity(1024)?;
    /// let allocation = arena.allocate(Layout::array::<i32>(2)?)?;
    /// let mut numbers = allocation.into_buffer::<i32>(2)?;
    /// numbers.as_mut_slice().fill(-1);
    ///
    /// let bytes = numbers.into_allocation().into_buffer::<u8>(8)?;
    /// assert_eq!(bytes.as_slice(), [0; 8]);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn into_allocation(self) -> Allocation {
        self.allocation
    }

    /// Turns the buffer into one that threads borrow by range, cut at `boundaries`.
    ///
    /// A *boundary* is a position in the buffer, up to [`len`](Self::len), in any order. They cut
    /// the buffer into pieces. A borrow of a range takes every piece the range touches. So cut
    /// where one user's data ends and the next one's begins.
    ///
    /// # Panics
    ///
    /// Panics if a boundary is past [`len`](Self::len). The buffer is then dropped, and its range
    /// stays taken.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::alloc::Layout;
    /// use tutti_graph_memory::Arena;
    ///
    /// let mut arena = Arena::with_capacity(1024)?;
    /// let allocation = arena.allocate(Layout::array::<f32>(8)?)?;
    /// let shared = allocation.into_buffer::<f32>(8)?.into_shared([4]);
    /// // Ranges 0..2 and 2..4 are in the same piece, so they cannot both be written.
    /// let first = shared.borrow_mut(&shared.region(0..2));
    /// assert!(shared.try_borrow_mut(&shared.region(2..4)).is_err());
    /// assert!(shared.try_borrow_mut(&shared.region(4..8)).is_ok());
    /// drop(first);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn into_shared(self, boundaries: impl IntoIterator<Item = usize>) -> SharedBuffer<T> {
        SharedBuffer::new(self, boundaries)
    }

    /// The first value.
    pub(crate) fn as_mut_ptr(&self) -> *mut T {
        self.allocation.start().as_ptr().cast()
    }
}
