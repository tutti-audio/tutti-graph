//! [`Arena`], a fixed block of memory, and [`Allocation`], a range it hands out.

use crate::block::Block;
use crate::buffer::Buffer;
use bytemuck::Zeroable;
use core::fmt;
use std::alloc::Layout;
use std::sync::Arc;

/// The unit of an arena, in bytes: 64, the size of a cache line.
///
/// Every range starts on a unit and is a whole number of units long. So two ranges never share a
/// cache line, and a type aligned to 64 bytes or less fits any range.
pub const UNIT: usize = 64;

/// The most allocations one arena has at a time: 65,536.
pub const MAX_ALLOCATIONS: u32 = 64 * 1024;

/// The nodes of the free-range bookkeeping for `live` allocations at most. A node records a live
/// allocation or a free range, and free ranges never touch (neighbours merge), so `n` live
/// allocations leave at most `n + 1` free ranges; the bookkeeping also keeps one node spare and
/// refuses with none. An arena holds at most [`MAX_ALLOCATIONS`], and at most one for each unit,
/// so with this many the allocations always run out before the nodes do.
const fn bookkeeping_nodes(units: u32) -> u32 {
    let live = if units < MAX_ALLOCATIONS {
        units
    } else {
        MAX_ALLOCATIONS
    };
    2 * live + 3
}

/// A fixed block of memory, taken once and filled with zeros, that hands out ranges.
///
/// Use it when you know how much you need. It never grows; for memory that does, see
/// [`Memory`](crate::Memory).
///
/// [`allocate`](Self::allocate) gives a range or says why it cannot. [`free`](Self::free) takes it
/// back. A range handed out again is zeroed first, so fresh memory always reads as zeros.
///
/// Both take `&mut self`, so one thread does them. The block is freed when the arena and every
/// allocation and buffer over it are dropped.
///
/// # Examples
///
/// ```
/// use std::alloc::Layout;
/// use tutti_graph_memory::{AllocError, Arena, UNIT};
///
/// let mut arena = Arena::with_capacity(1024)?;
/// let first = arena.allocate(Layout::array::<u8>(1000)?)?;
/// // Ranges are whole units, so 1000 bytes took 1024.
/// assert_eq!(arena.allocated(), 1024);
///
/// // It is full, and it does not grow.
/// let refused = arena.allocate(Layout::array::<u8>(UNIT)?);
/// assert!(matches!(refused, Err(AllocError::NoRoom { .. })));
///
/// arena.free(first)?;
/// assert_eq!(arena.allocated(), 0);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct Arena {
    block: Arc<Block>,
    ranges: offset_allocator::Allocator<u32>,
    /// The capacity in units.
    units: u32,
    /// The units of the live allocations.
    allocated: u32,
    /// The live allocations.
    live_allocations: u32,
    /// One past the last unit ever handed out: the units from here on are still zero from the
    /// allocation of the block.
    touched: u32,
}

impl fmt::Debug for Arena {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Arena")
            .field("capacity", &self.capacity())
            .field("allocated", &self.allocated())
            .field("allocations", &self.live_allocations)
            .finish_non_exhaustive()
    }
}

impl Arena {
    /// Creates an arena of at least `capacity` bytes, rounded up to whole [`UNIT`]s.
    ///
    /// # Errors
    ///
    /// - [`CapacityError::TooLarge`] past `u32::MAX` units, or past what a `usize` counts once
    ///   rounded up.
    /// - [`CapacityError::Refused`] if the system does not give the memory.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_memory::Arena;
    ///
    /// assert_eq!(Arena::with_capacity(100)?.capacity(), 128);
    /// assert!(Arena::with_capacity(usize::MAX).is_err());
    /// # Ok::<(), tutti_graph_memory::CapacityError>(())
    /// ```
    pub fn with_capacity(capacity: usize) -> Result<Self, CapacityError> {
        let too_large = CapacityError::TooLarge { capacity };
        let units = u32::try_from(capacity.div_ceil(UNIT)).map_err(|_| too_large)?;
        // Rounded up, a capacity near `usize::MAX` passes what a `usize` counts.
        let len = (units as usize).checked_mul(UNIT).ok_or(too_large)?;
        let block = Block::new_zeroed(len).ok_or(CapacityError::Refused { capacity: len })?;
        Ok(Self {
            block: Arc::new(block),
            ranges: offset_allocator::Allocator::with_max_allocs(units, bookkeeping_nodes(units)),
            units,
            allocated: 0,
            live_allocations: 0,
            touched: 0,
        })
    }

    /// Returns a zeroed range for `layout`: its size rounded up to whole units, at least one.
    ///
    /// It never grows the arena, waits or panics.
    ///
    /// # How long it takes
    ///
    /// Finding a free range takes constant time. Zeroing takes time in proportion to the part of
    /// the range that was used before.
    ///
    /// Free ranges are sorted into sizes, eight to each doubling. So a free range less than an
    /// eighth longer than the size asked may be passed over. This also bounds how the free memory
    /// splits. A request up to [`largest_free`](Self::largest_free) always succeeds.
    ///
    /// # Errors
    ///
    /// - [`AllocError::Alignment`] if the alignment is more than a [`UNIT`].
    /// - [`AllocError::TooManyAllocations`] if there are already [`MAX_ALLOCATIONS`].
    /// - [`AllocError::NoRoom`] if no free range is long enough.
    ///
    /// See [`Arena`] for an example.
    pub fn allocate(&mut self, layout: Layout) -> Result<Allocation, AllocError> {
        if layout.align() > UNIT {
            return Err(AllocError::Alignment {
                align: layout.align(),
            });
        }
        if self.live_allocations == MAX_ALLOCATIONS {
            return Err(AllocError::TooManyAllocations {
                max: MAX_ALLOCATIONS,
            });
        }
        let range = u32::try_from(layout.size().div_ceil(UNIT).max(1))
            .ok()
            .and_then(|units| Some((units, self.ranges.allocate(units)?)));
        let Some((units, range)) = range else {
            return Err(AllocError::NoRoom {
                requested: layout.size(),
                largest_free: self.largest_free(),
            });
        };
        let (start, end) = (range.offset, range.offset + units);
        let used = start..end.min(self.touched);
        if !used.is_empty() {
            // SAFETY: the units `used` are inside the block, and no view of them is live: the
            // allocator hands out disjoint ranges, and this one was free, so whatever allocation
            // covered it before was freed, which took it by value and with it every buffer over it.
            unsafe {
                self.block
                    .base()
                    .add(used.start as usize * UNIT)
                    .write_bytes(0, used.len() * UNIT);
            }
        }
        self.touched = self.touched.max(end);
        self.allocated += units;
        self.live_allocations += 1;
        Ok(Allocation {
            block: Arc::clone(&self.block),
            range,
            units,
            written: false,
        })
    }

    /// Returns a range for each of `layouts`, in order, or none at all.
    ///
    /// If one is refused, the ranges already taken are freed, and the arena is as it was. All
    /// layouts are read before the first range is taken.
    ///
    /// # Errors
    ///
    /// Returns the first [`AllocError`] of [`allocate`](Self::allocate).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::alloc::Layout;
    /// use tutti_graph_memory::Arena;
    ///
    /// let mut arena = Arena::with_capacity(1024)?;
    /// let small = Layout::array::<u8>(64)?;
    /// let huge = Layout::array::<u8>(4096)?;
    /// assert!(arena.allocate_all([small, huge]).is_err());
    /// assert_eq!(arena.allocated(), 0);
    /// assert_eq!(arena.allocate_all([small, small])?.len(), 2);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn allocate_all(
        &mut self,
        layouts: impl IntoIterator<Item = Layout>,
    ) -> Result<Vec<Allocation>, AllocError> {
        let layouts: Vec<Layout> = layouts.into_iter().collect();
        let mut taken = Vec::with_capacity(layouts.len());
        for layout in layouts {
            match self.allocate(layout) {
                Ok(allocation) => taken.push(allocation),
                Err(error) => {
                    for allocation in taken.into_iter().rev() {
                        let freed = self.free(allocation);
                        debug_assert!(freed.is_ok(), "this arena made each allocation above");
                    }
                    return Err(error);
                }
            }
        }
        Ok(taken)
    }

    /// Takes a range back, so that it can be handed out again.
    ///
    /// See [`Arena`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`ForeignAllocation`] if another arena made the allocation. The error hands it back.
    pub fn free(&mut self, allocation: Allocation) -> Result<(), ForeignAllocation> {
        if !self.owns(&allocation) {
            return Err(ForeignAllocation(allocation));
        }
        self.ranges.free(allocation.range);
        self.allocated -= allocation.units;
        self.live_allocations -= 1;
        Ok(())
    }

    /// Returns the size of the arena, in bytes.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.units as usize * UNIT
    }

    /// Returns the bytes taken by allocations, in whole units.
    #[must_use]
    pub const fn allocated(&self) -> usize {
        self.allocated as usize * UNIT
    }

    /// Returns the longest range [`allocate`](Self::allocate) is sure to give now, in bytes.
    ///
    /// It is the longest free range, rounded down to one of the sizes ranges are sorted by.
    #[must_use]
    pub fn largest_free(&self) -> usize {
        self.ranges.storage_report().largest_free_region as usize * UNIT
    }

    /// Returns whether this arena made the allocation.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::alloc::Layout;
    /// use tutti_graph_memory::Arena;
    ///
    /// let mut arena = Arena::with_capacity(1024)?;
    /// let other = Arena::with_capacity(1024)?;
    /// let allocation = arena.allocate(Layout::new::<u8>())?;
    /// assert!(arena.owns(&allocation));
    /// assert!(!other.owns(&allocation));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn owns(&self, allocation: &Allocation) -> bool {
        Arc::ptr_eq(&allocation.block, &self.block)
    }

    /// The live allocations.
    pub(crate) const fn allocation_count(&self) -> u32 {
        self.live_allocations
    }

    /// Whether [`allocate`](Self::allocate) gives a range of `units` now: one more allocation fits
    /// and a free range's bin reaches the units' bin.
    pub(crate) fn can_allocate(&self, units: u64) -> bool {
        self.live_allocations < MAX_ALLOCATIONS
            && (self.largest_free() / UNIT) as u64 >= round_up_to_bin(units)
    }
}

/// The smallest number of units whose fresh arena gives a range of `units`: `units` rounded up to
/// the size bins [`Arena::allocate`] searches by, eight steps to each doubling. A fresh arena's one
/// free range is found by the bin its length rounds down to, and a request by the bin its size
/// rounds up to, so an arena of exactly this many units gives the range and one unit fewer does
/// not, whenever `units` is not itself a bin.
pub(crate) const fn round_up_to_bin(units: u64) -> u64 {
    const STEP_BITS: u32 = 3;
    const STEPS: u64 = 1 << STEP_BITS;
    if units < STEPS {
        return units;
    }
    // The bit below the `STEP_BITS` that pick a step within the doubling.
    let shift = units.ilog2() - STEP_BITS;
    let step = 1u64 << shift;
    units.div_ceil(step) * step
}

/// A range of an [`Arena`], with one owner.
///
/// Turn it into a [`Buffer`] with [`into_buffer`](Self::into_buffer), and give it back with
/// [`Arena::free`]. If you drop it instead, the range stays taken for as long as the arena lives.
///
/// It cannot be copied or cloned. Freeing moves it, so a range is freed only once:
///
/// ```compile_fail,E0382
/// # use std::alloc::Layout;
/// # use tutti_graph_memory::Arena;
/// let mut arena = Arena::with_capacity(1024).unwrap();
/// let allocation = arena.allocate(Layout::new::<u8>()).unwrap();
/// arena.free(allocation);
/// arena.free(allocation);
/// ```
///
/// There is no second handle to free:
///
/// ```compile_fail,E0599
/// # use std::alloc::Layout;
/// # use tutti_graph_memory::Arena;
/// let mut arena = Arena::with_capacity(1024).unwrap();
/// let allocation = arena.allocate(Layout::new::<u8>()).unwrap();
/// let twin = allocation.clone();
/// ```
#[must_use = "an allocation that is dropped keeps its range taken: free it with `Arena::free`"]
pub struct Allocation {
    block: Arc<Block>,
    range: offset_allocator::Allocation<u32>,
    units: u32,
    /// Whether a buffer has used the range since it was zeroed.
    written: bool,
}

impl fmt::Debug for Allocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Allocation")
            .field("offset", &(self.range.offset as usize * UNIT))
            .field("len", &self.len())
            .finish_non_exhaustive()
    }
}

impl Allocation {
    /// Returns the length of the range, in bytes: whole units.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.units as usize * UNIT
    }

    /// Returns `false`, as a range is at least one unit.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.units == 0
    }

    /// Turns the range into `len` values of `T`, each zero.
    ///
    /// A range that a buffer used before is zeroed first, so a value of one type is never read as
    /// another. A `T` aligned to more than a [`UNIT`] does not compile; see [`Buffer`].
    ///
    /// # Errors
    ///
    /// Returns [`BufferTooLong`] if `len` values of `T` do not fit the range. The error hands the
    /// allocation back.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::alloc::Layout;
    /// use tutti_graph_memory::Arena;
    ///
    /// let mut arena = Arena::with_capacity(1024)?;
    /// let allocation = arena.allocate(Layout::array::<f32>(16)?)?;
    /// // 16 floats were asked for, and the range is one unit: room for 16, not 17.
    /// let error = allocation.into_buffer::<f32>(17).unwrap_err();
    /// assert_eq!(error.requested(), 17);
    /// let buffer = error.into_allocation().into_buffer::<f32>(16)?;
    /// assert_eq!(buffer.len(), 16);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn into_buffer<T: Zeroable + Copy>(
        mut self,
        len: usize,
    ) -> Result<Buffer<T>, BufferTooLong> {
        let fits = len
            .checked_mul(size_of::<T>())
            .is_some_and(|bytes| bytes <= self.len());
        if !fits {
            return Err(BufferTooLong {
                allocation: self,
                len,
                size: size_of::<T>(),
            });
        }
        if self.written {
            // SAFETY: the range is inside the block and this allocation owns it alone: no buffer
            // over it is live, as making one took the allocation by value.
            unsafe { self.start().write_bytes(0, self.len()) };
        }
        self.written = true;
        Ok(Buffer::new(self, len))
    }

    /// The first byte of the range, aligned to a unit.
    pub(crate) fn start(&self) -> core::ptr::NonNull<u8> {
        // SAFETY: the offset is inside the block: the allocator gives offsets within its capacity.
        unsafe { self.block.base().add(self.range.offset as usize * UNIT) }
    }
}

/// An allocation was given to an [`Arena`] or [`Memory`](crate::Memory) that did not make it.
#[derive(Debug, thiserror::Error)]
#[error("the allocation was made by another arena")]
pub struct ForeignAllocation(pub(crate) Allocation);

impl ForeignAllocation {
    /// Returns the allocation, to free where it was made.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::alloc::Layout;
    /// use tutti_graph_memory::Arena;
    ///
    /// let mut arena = Arena::with_capacity(1024)?;
    /// let mut other = Arena::with_capacity(1024)?;
    /// let allocation = arena.allocate(Layout::new::<u8>())?;
    /// let error = other.free(allocation).unwrap_err();
    /// arena.free(error.into_allocation())?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn into_allocation(self) -> Allocation {
        self.0
    }
}

/// [`Allocation::into_buffer`] was asked for more values than the range fits.
#[derive(Debug, thiserror::Error)]
#[error("{len} values of {size} bytes do not fit an allocation of {} bytes", allocation.len())]
pub struct BufferTooLong {
    allocation: Allocation,
    len: usize,
    size: usize,
}

impl BufferTooLong {
    /// Returns the number of values asked for.
    #[must_use]
    pub const fn requested(&self) -> usize {
        self.len
    }

    /// Returns the allocation, still taken: free it, or make a shorter buffer of it.
    ///
    /// See [`Allocation::into_buffer`] for an example.
    pub fn into_allocation(self) -> Allocation {
        self.allocation
    }
}

/// Why [`Arena::with_capacity`] made no arena.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, Hash)]
#[non_exhaustive]
pub enum CapacityError {
    /// The capacity is more than `u32::MAX` units, or once rounded up more than a `usize` counts.
    #[error(
        "an arena holds at most {} units of {UNIT} bytes, and {capacity} bytes is more",
        u32::MAX
    )]
    TooLarge {
        /// The capacity asked for, in bytes.
        capacity: usize,
    },
    /// The system did not give the memory.
    #[error("the global allocator refused {capacity} bytes")]
    Refused {
        /// The capacity, rounded up to whole units.
        capacity: usize,
    },
}

/// Why no range was given, by [`Arena::allocate`] or [`Memory::allocate`](crate::Memory::allocate).
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, Hash)]
#[non_exhaustive]
pub enum AllocError {
    /// No free range is long enough.
    ///
    /// A range less than an eighth longer than the size asked may be passed over, as
    /// [`Arena::allocate`] describes. From a [`Memory`](crate::Memory), an arena big enough would
    /// pass the limit.
    #[error("no free range holds {requested} bytes; the longest given now is {largest_free}")]
    NoRoom {
        /// The size asked for, in bytes.
        requested: usize,
        /// The longest free range, in bytes, as [`Arena::largest_free`] reports it.
        largest_free: usize,
    },
    /// There are already [`MAX_ALLOCATIONS`] allocations.
    #[error("the arena holds {max} allocations, its most")]
    TooManyAllocations {
        /// [`MAX_ALLOCATIONS`].
        max: u32,
    },
    /// A [`Memory`](crate::Memory) needed a new arena, and the system did not give it.
    #[error("the global allocator refused an arena of {capacity} bytes")]
    Refused {
        /// The capacity of that arena, in bytes.
        capacity: usize,
    },
    /// The alignment asked for is more than a [`UNIT`].
    #[error("a range is aligned to {UNIT} bytes, and {align} is asked")]
    Alignment {
        /// The alignment asked for.
        align: usize,
    },
}
