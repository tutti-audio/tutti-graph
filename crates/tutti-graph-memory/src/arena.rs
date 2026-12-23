//! [`Arena`], the allocator, and [`Allocation`], a range it hands out.

use crate::block::Block;
use crate::buffer::Buffer;
use bytemuck::Zeroable;
use core::fmt;
use std::alloc::Layout;
use std::sync::Arc;

/// The unit of an arena, in bytes: a cache line. Every range starts on a unit and is whole units
/// long, so two ranges never share a cache line and a type aligned up to a unit fits any range.
pub const UNIT: usize = 64;

/// The most allocations an arena holds at once. [`Arena::allocate`] refuses one more with
/// [`AllocError::TooManyAllocations`].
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

/// A fixed arena of zeroed memory: it takes its memory once and hands out ranges of it.
///
/// It never grows. [`allocate`](Self::allocate) gives a range of the free memory or refuses by
/// name; [`free`](Self::free) takes a range back. A range handed out again is zeroed first, so
/// fresh memory always reads as zeros. Which range an allocation takes is chosen in constant time
/// over size bins, which bounds how the free memory splits.
///
/// Allocating and freeing take `&mut self`: one thread does them. The memory itself is freed when
/// the arena and every allocation and buffer over it are gone.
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
    /// An arena of at least `capacity` bytes, rounded up to whole [`UNIT`]s, zeroed.
    ///
    /// # Errors
    ///
    /// [`CapacityError::TooLarge`] past `u32::MAX` units or, rounded up, past what a `usize`
    /// counts, and [`CapacityError::Refused`] when the
    /// global allocator does not give the memory.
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

    /// A range for `layout`, zeroed: its size rounded up to whole units, at least one.
    ///
    /// It never grows the arena, waits or panics when it cannot give one. Free ranges are found by
    /// size bins of eight steps to each doubling, so it takes constant time and may pass over a
    /// free range less than one step (an eighth) longer than the size asked: what it can always
    /// give is a range up to [`largest_free`](Self::largest_free). It then zeroes the part of the
    /// range that was used before, in time linear in its length.
    ///
    /// # Errors
    ///
    /// [`AllocError::Alignment`] for an alignment past a [`UNIT`], [`AllocError::TooManyAllocations`]
    /// when [`MAX_ALLOCATIONS`] are live, and [`AllocError::NoRoom`] when no free range is that long.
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

    /// A range for each of `layouts`, in order, or none of them: when one is refused, the ranges
    /// already taken are freed and the arena is as it was. The layouts are all read before the
    /// first range is taken.
    ///
    /// # Errors
    ///
    /// The first [`AllocError`] of [`allocate`](Self::allocate).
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

    /// Takes `allocation` back: its range is free for the next [`allocate`](Self::allocate).
    ///
    /// # Errors
    ///
    /// [`ForeignAllocation`], which gives `allocation` back, if another arena made it.
    pub fn free(&mut self, allocation: Allocation) -> Result<(), ForeignAllocation> {
        if !self.owns(&allocation) {
            return Err(ForeignAllocation(allocation));
        }
        self.ranges.free(allocation.range);
        self.allocated -= allocation.units;
        self.live_allocations -= 1;
        Ok(())
    }

    /// The capacity, in bytes: whole units.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.units as usize * UNIT
    }

    /// The bytes of the live allocations: whole units.
    #[must_use]
    pub const fn allocated(&self) -> usize {
        self.allocated as usize * UNIT
    }

    /// The longest range [`allocate`](Self::allocate) can give now, in bytes: the longest free
    /// range rounded down to its size bin.
    #[must_use]
    pub fn largest_free(&self) -> usize {
        self.ranges.storage_report().largest_free_region as usize * UNIT
    }

    /// Whether `allocation` is a range of this arena.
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

/// A range of an [`Arena`], owned: neither `Copy` nor `Clone`, and taken back by
/// [`Arena::free`]. One dropped instead keeps its range taken for the life of the arena.
///
/// Freeing moves it, so a range is freed once:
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
/// and there is no second handle to free:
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
    /// The length of the range, in bytes: whole units.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.units as usize * UNIT
    }

    /// Whether the range is empty: never, as a range is at least one unit.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.units == 0
    }

    /// The range as `len` values of `T`, each zero. A range a buffer used before is zeroed
    /// first, so a value of one type is never read as another.
    ///
    /// # Errors
    ///
    /// [`BufferTooLong`], which gives the allocation back, if `len` values of `T` are longer than
    /// the range.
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

/// An allocation given back by [`Arena::free`] or [`Memory::free`](crate::Memory::free): another
/// arena or memory made it.
#[derive(Debug, thiserror::Error)]
#[error("the allocation was made by another arena")]
pub struct ForeignAllocation(pub(crate) Allocation);

impl ForeignAllocation {
    /// The allocation, to free where it was made.
    pub fn into_allocation(self) -> Allocation {
        self.0
    }
}

/// An allocation given back by [`Allocation::into_buffer`]: the values asked for are longer than its
/// range.
#[derive(Debug, thiserror::Error)]
#[error("{len} values of {size} bytes do not fit an allocation of {} bytes", allocation.len())]
pub struct BufferTooLong {
    allocation: Allocation,
    len: usize,
    size: usize,
}

impl BufferTooLong {
    /// The number of values asked for.
    #[must_use]
    pub const fn requested(&self) -> usize {
        self.len
    }

    /// The allocation, still taken: to free, or to make a shorter buffer of.
    pub fn into_allocation(self) -> Allocation {
        self.allocation
    }
}

/// Why [`Arena::with_capacity`] made no arena.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, Hash)]
#[non_exhaustive]
pub enum CapacityError {
    /// The capacity is more than `u32::MAX` units, or rounded up to whole units it is more than a
    /// `usize` counts.
    #[error(
        "an arena holds at most {} units of {UNIT} bytes, and {capacity} bytes is more",
        u32::MAX
    )]
    TooLarge {
        /// The capacity asked for, in bytes.
        capacity: usize,
    },
    /// The global allocator did not give the memory.
    #[error("the global allocator refused {capacity} bytes")]
    Refused {
        /// The capacity, rounded up to whole units.
        capacity: usize,
    },
}

/// Why [`Arena::allocate`] or [`Memory::allocate`](crate::Memory::allocate) gave no range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, Hash)]
#[non_exhaustive]
pub enum AllocError {
    /// No free range was found for the size: none is that long, or none is longer by the bin step
    /// that [`Arena::allocate`] searches by. From a [`Memory`](crate::Memory), growing by an arena
    /// that would give it passes the memory's limit.
    #[error("no free range holds {requested} bytes; the longest given now is {largest_free}")]
    NoRoom {
        /// The size asked for, in bytes.
        requested: usize,
        /// The longest free range, in bytes, as [`Arena::largest_free`] reads it.
        largest_free: usize,
    },
    /// [`MAX_ALLOCATIONS`] allocations are live.
    #[error("the arena holds {max} allocations, its most")]
    TooManyAllocations {
        /// [`MAX_ALLOCATIONS`].
        max: u32,
    },
    /// A [`Memory`](crate::Memory) found no room and the global allocator did not give the arena
    /// it would grow by.
    #[error("the global allocator refused an arena of {capacity} bytes")]
    Refused {
        /// The capacity of the arena, in bytes.
        capacity: usize,
    },
    /// The alignment is more than a [`UNIT`].
    #[error("a range is aligned to {UNIT} bytes, and {align} is asked")]
    Alignment {
        /// The alignment asked for.
        align: usize,
    },
}
