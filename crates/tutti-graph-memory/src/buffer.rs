//! [`Buffer`], a range of an arena as values of one type, with one owner.

use crate::arena::{Allocation, UNIT};
use crate::shared::SharedBuffer;
use bytemuck::Zeroable;
use core::fmt;
use core::marker::PhantomData;

/// `len` values of `T` over an [`Allocation`], owned alone: it reads and writes like a `Box<[T]>`.
///
/// It is made by [`Allocation::into_buffer`], which gives zeros, and it gives its allocation back
/// with [`into_allocation`](Self::into_allocation). It is `Send` and `Sync` when `T` is.
///
/// A `T` aligned past a [`UNIT`] does not compile:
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
/// and one aligned to a unit does:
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

    /// The number of values.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether there is no value.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The values.
    #[must_use]
    pub fn as_slice(&self) -> &[T] {
        // SAFETY: the range starts on a unit, which `new` checked is aligned for `T`, holds `len`
        // values of `T` (checked by `Allocation::into_buffer`), each a valid `T` (zeros, which
        // `Zeroable` makes a value, or a `T` written through this buffer). This buffer owns the
        // range alone, and `&self` keeps it from being written while the slice lives.
        unsafe { core::slice::from_raw_parts(self.as_mut_ptr(), self.len) }
    }

    /// The values, to change.
    #[must_use]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        // SAFETY: as for `as_slice`, and `&mut self` makes this the only view of the range.
        unsafe { core::slice::from_raw_parts_mut(self.as_mut_ptr(), self.len) }
    }

    /// The allocation the values are in, to ask which memory made it.
    #[must_use]
    pub const fn allocation(&self) -> &Allocation {
        &self.allocation
    }

    /// The allocation back, to free or to hold values of another type (which it zeroes first).
    pub fn into_allocation(self) -> Allocation {
        self.allocation
    }

    /// The buffer shared, cut at `boundaries`: positions up to [`len`](Self::len), in any order.
    /// A borrow of a [`Region`](crate::Region) of a [`SharedBuffer`] takes every piece between two cuts that its range meets.
    ///
    /// # Panics
    ///
    /// If a boundary is past [`len`](Self::len). The buffer is then dropped, and its range stays
    /// taken.
    pub fn into_shared(self, boundaries: impl IntoIterator<Item = usize>) -> SharedBuffer<T> {
        SharedBuffer::new(self, boundaries)
    }

    /// The first value.
    pub(crate) fn as_mut_ptr(&self) -> *mut T {
        self.allocation.start().as_ptr().cast()
    }
}
