//! [`Memory`], a set of arenas that grows.

use crate::arena::{
    AllocError, Allocation, Arena, CapacityError, ForeignAllocation, UNIT, round_up_to_bin,
};
use core::fmt;
use std::alloc::Layout;

/// Zeroed memory that grows as it is used, as a `Vec` does, under an optional limit.
///
/// It is a set of [`Arena`]s, and every allocation is inside one of them. Use it when you do not
/// know how much you will need. Growing asks the system for memory, so use it from a thread that
/// may do that. The threads that read the ranges are not affected.
///
/// Every call takes `&mut self`: one thread allocates, frees and grows.
///
/// # Examples
///
/// ```
/// use std::alloc::Layout;
/// use tutti_graph_memory::Memory;
///
/// let mut memory = Memory::new();
/// assert_eq!(memory.capacity(), 0);
///
/// let first = memory.allocate(Layout::array::<u8>(1024)?)?;
/// let second = memory.allocate(Layout::array::<u8>(64)?)?;
/// // The first arena was full, so a second was added, as large as the first.
/// assert_eq!((memory.arena_count(), memory.capacity()), (2, 2048));
///
/// memory.free(first)?;
/// memory.free(second)?;
/// memory.shrink_to_fit();
/// assert_eq!(memory.capacity(), 0);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # How it grows
///
/// [`allocate`](Self::allocate) tries the arenas in the order they were added. When none has room,
/// it adds one as large as all the others together, or larger if the range needs it. So a memory
/// of `n` bytes has about `log2(n)` arenas.
///
/// The new arena is cut down to the room left under the [limit](Self::set_limit), and to
/// `u32::MAX` units. If the system refuses that size, it tries the range's size alone.
///
/// An empty arena is given back only by [`shrink_to`](Self::shrink_to) or
/// [`shrink_to_fit`](Self::shrink_to_fit).
///
/// # Bookkeeping
///
/// Each arena also keeps records on the heap, about 64 bytes for each unit, up to about 4 MiB for
/// a large arena. The limit does not count them.
#[derive(Default)]
pub struct Memory {
    arenas: Vec<Arena>,
    /// The most bytes the arenas may hold together.
    limit: Option<usize>,
}

impl fmt::Debug for Memory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Memory")
            .field("capacity", &self.capacity())
            .field("allocated", &self.allocated())
            .field("arenas", &self.arenas.len())
            .field("limit", &self.limit)
            .finish()
    }
}

impl Memory {
    /// Creates a memory with no arena and no limit. It takes no memory until the first allocation.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            arenas: Vec::new(),
            limit: None,
        }
    }

    /// Creates a memory with one arena of at least `capacity` bytes, and no limit.
    ///
    /// # Errors
    ///
    /// Returns the [`CapacityError`] of [`Arena::with_capacity`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_memory::Memory;
    ///
    /// let memory = Memory::with_capacity(4096)?;
    /// assert_eq!((memory.arena_count(), memory.capacity()), (1, 4096));
    /// # Ok::<(), tutti_graph_memory::CapacityError>(())
    /// ```
    pub fn with_capacity(capacity: usize) -> Result<Self, CapacityError> {
        Ok(Self {
            arenas: vec![Arena::with_capacity(capacity)?],
            limit: None,
        })
    }

    /// Sets the most bytes the arenas may hold together, or lifts the limit with `None`.
    ///
    /// A limit below the present size takes nothing away. The memory only stops growing.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::alloc::Layout;
    /// use tutti_graph_memory::{AllocError, Memory};
    ///
    /// let mut memory = Memory::new();
    /// memory.set_limit(Some(1024));
    /// let refused = memory.allocate(Layout::array::<u8>(2048)?);
    /// assert!(matches!(refused, Err(AllocError::NoRoom { .. })));
    /// assert_eq!(memory.limit(), Some(1024));
    /// # Ok::<(), std::alloc::LayoutError>(())
    /// ```
    pub const fn set_limit(&mut self, limit: Option<usize>) {
        self.limit = limit;
    }

    /// Returns the limit, if one is set.
    #[must_use]
    pub const fn limit(&self) -> Option<usize> {
        self.limit
    }

    /// Returns a zeroed range for `layout`, adding an arena if none has room.
    ///
    /// See [`Arena::allocate`] for what a range is, and [`Memory`] for an example.
    ///
    /// # Errors
    ///
    /// - [`AllocError::Alignment`] if the alignment is more than a [`UNIT`].
    /// - [`AllocError::NoRoom`] if no arena has the range, and none that would fits under the limit
    ///   or within `u32::MAX` units.
    /// - [`AllocError::TooManyAllocations`] instead of that, if every arena already has
    ///   [`MAX_ALLOCATIONS`](crate::MAX_ALLOCATIONS).
    /// - [`AllocError::Refused`] if the system gives no memory for a new arena.
    pub fn allocate(&mut self, layout: Layout) -> Result<Allocation, AllocError> {
        let mut every_full = !self.arenas.is_empty();
        for arena in &mut self.arenas {
            match arena.allocate(layout) {
                Ok(allocation) => return Ok(allocation),
                Err(AllocError::NoRoom { .. }) => every_full = false,
                Err(AllocError::TooManyAllocations { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        if layout.align() > UNIT {
            return Err(AllocError::Alignment {
                align: layout.align(),
            });
        }
        let units = units_for(layout.size());
        match self.arena_to_grow_by(units, layout.size()) {
            // A fresh arena of at least the size's bin gives the range (the bin test pins it).
            Ok(mut arena) => {
                let allocation = arena.allocate(layout);
                self.arenas.push(arena);
                allocation
            }
            Err(AllocError::NoRoom { .. }) if every_full => Err(AllocError::TooManyAllocations {
                max: crate::MAX_ALLOCATIONS,
            }),
            Err(error) => Err(error),
        }
    }

    /// Returns a range for each of `layouts`, in order, or none at all.
    ///
    /// If one is refused, the ranges already taken are freed. Arenas added on the way stay, empty,
    /// until a shrink.
    ///
    /// # Errors
    ///
    /// Returns the first [`AllocError`] of [`allocate`](Self::allocate).
    ///
    /// # Examples
    ///
    /// ```
    /// use std::alloc::Layout;
    /// use tutti_graph_memory::Memory;
    ///
    /// let mut memory = Memory::new();
    /// let ranges = memory.allocate_all([Layout::array::<f32>(512)?; 2])?;
    /// assert_eq!(ranges.len(), 2);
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
                        debug_assert!(freed.is_ok(), "this memory made each allocation above");
                    }
                    return Err(error);
                }
            }
        }
        Ok(taken)
    }

    /// Returns whether an arena of this memory made the allocation.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::alloc::Layout;
    /// use tutti_graph_memory::Memory;
    ///
    /// let mut memory = Memory::new();
    /// let range = memory.allocate(Layout::new::<u8>())?;
    /// assert!(memory.owns(&range));
    /// assert!(!Memory::new().owns(&range));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn owns(&self, allocation: &Allocation) -> bool {
        self.arenas.iter().any(|arena| arena.owns(allocation))
    }

    /// Takes a range back to the arena it came from. See [`Memory`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`ForeignAllocation`] if no arena of this memory made it. The error hands it back.
    pub fn free(&mut self, allocation: Allocation) -> Result<(), ForeignAllocation> {
        match self.arenas.iter_mut().find(|arena| arena.owns(&allocation)) {
            Some(arena) => arena.free(allocation),
            None => Err(ForeignAllocation(allocation)),
        }
    }

    /// Makes sure that one range of `len` bytes can be allocated without growing.
    ///
    /// It adds an arena for it, as [`allocate`](Self::allocate) would, unless one already has room.
    /// Call it where asking for memory is fine, before the point where it is not.
    ///
    /// Unlike `Vec::try_reserve`, it reserves one range, not room beside what is already allocated.
    /// Two calls for `len` reserve one range of `len`.
    ///
    /// # Errors
    ///
    /// - [`AllocError::NoRoom`] if no arena that would fit it is allowed by the limit or by
    ///   `u32::MAX` units.
    /// - [`AllocError::Refused`] if the system gives no memory.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::alloc::Layout;
    /// use tutti_graph_memory::Memory;
    ///
    /// let mut memory = Memory::new();
    /// memory.try_reserve_range(4096)?;
    /// memory.try_reserve_range(4096)?;
    /// assert_eq!(memory.arena_count(), 1);
    /// memory.allocate(Layout::array::<u8>(4096)?)?;
    /// assert_eq!(memory.arena_count(), 1);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn try_reserve_range(&mut self, len: usize) -> Result<(), AllocError> {
        let units = units_for(len);
        if self.arenas.iter().any(|arena| arena.can_allocate(units)) {
            return Ok(());
        }
        let arena = self.arena_to_grow_by(units, len)?;
        self.arenas.push(arena);
        Ok(())
    }

    /// Gives back empty arenas, largest first, but keeps at least `min_capacity` bytes.
    ///
    /// An arena whose removal would leave less is passed over.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_memory::Memory;
    ///
    /// let mut memory = Memory::with_capacity(4096)?;
    /// memory.shrink_to(1024);
    /// assert_eq!(memory.capacity(), 4096);
    /// memory.shrink_to(0);
    /// assert_eq!(memory.capacity(), 0);
    /// # Ok::<(), tutti_graph_memory::CapacityError>(())
    /// ```
    pub fn shrink_to(&mut self, min_capacity: usize) {
        let mut empty: Vec<usize> = (0..self.arenas.len())
            .filter(|&i| self.arenas[i].allocation_count() == 0)
            .collect();
        empty.sort_by_key(|&i| core::cmp::Reverse(self.arenas[i].capacity()));
        let mut capacity = self.capacity();
        let mut dropped = vec![false; self.arenas.len()];
        for i in empty {
            let size = self.arenas[i].capacity();
            if capacity - size >= min_capacity {
                capacity -= size;
                dropped[i] = true;
            }
        }
        let mut index = 0;
        self.arenas.retain(|_| {
            let keep = !dropped[index];
            index += 1;
            keep
        });
    }

    /// Gives back every empty arena. See [`Memory`] for an example.
    pub fn shrink_to_fit(&mut self) {
        self.shrink_to(0);
    }

    /// Returns the size of all arenas together, in bytes.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.arenas.iter().map(Arena::capacity).sum()
    }

    /// Returns the bytes taken by allocations, in all arenas.
    #[must_use]
    pub fn allocated(&self) -> usize {
        self.arenas.iter().map(Arena::allocated).sum()
    }

    /// Returns the longest range [`allocate`](Self::allocate) is sure to give without growing.
    #[must_use]
    pub fn largest_free(&self) -> usize {
        self.arenas
            .iter()
            .map(Arena::largest_free)
            .max()
            .unwrap_or(0)
    }

    /// Returns how many arenas there are.
    #[must_use]
    pub fn arena_count(&self) -> usize {
        self.arenas.len()
    }

    /// Makes an arena that gives a range of `units`, for the caller to add: as large as every arena
    /// together and at least the units' bin, clipped to the room under the limit and to `u32::MAX`
    /// units. When the global allocator refuses that size, or it is past what a `usize` counts in
    /// bytes, it tries once more with the units' bin alone. `requested` is the size asked for, in
    /// bytes, for the error.
    fn arena_to_grow_by(&self, units: u64, requested: usize) -> Result<Arena, AllocError> {
        let no_room = AllocError::NoRoom {
            requested,
            largest_free: self.largest_free(),
        };
        let needed = round_up_to_bin(units);
        let capacity = (self.capacity() / UNIT) as u64;
        let room = self
            .limit
            .map_or(u64::MAX, |limit| {
                ((limit / UNIT) as u64).saturating_sub(capacity)
            })
            .min(u64::from(u32::MAX));
        if needed > room {
            return Err(no_room);
        }
        let doubled = needed.max(capacity).min(room);
        let sizes: &[u64] = if doubled == needed {
            &[needed]
        } else {
            &[doubled, needed]
        };
        let mut error = no_room;
        for &size in sizes {
            let capacity = usize::try_from(size)
                .ok()
                .and_then(|units| units.checked_mul(UNIT));
            match capacity.map(Arena::with_capacity) {
                Some(Ok(arena)) => return Ok(arena),
                Some(Err(CapacityError::Refused { capacity })) => {
                    error = AllocError::Refused { capacity };
                }
                Some(Err(CapacityError::TooLarge { .. })) | None => {}
            }
        }
        Err(error)
    }
}

/// The units a range of `len` bytes takes: at least one.
fn units_for(len: usize) -> u64 {
    len.div_ceil(UNIT).max(1) as u64
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;

    /// A fresh arena of a size's bin gives a range of that size, and one unit fewer does not when
    /// the size is not a bin: the bins `round_up_to_bin` computes are offset-allocator's.
    #[test]
    fn a_fresh_arena_of_the_bin_gives_the_range_and_one_unit_less_does_not() {
        let mut sizes: Vec<u64> = (1..=600).collect();
        for shift in 10..=24 {
            let base = 1u64 << shift;
            sizes.extend([
                base - 1,
                base,
                base + 1,
                base + base / 8 + 1,
                base * 3 / 2 + 7,
            ]);
        }
        for units in sizes {
            let bin = round_up_to_bin(units);
            assert!(
                bin >= units && bin - units <= units / 8 + 1,
                "{units} -> {bin}"
            );
            let layout = Layout::from_size_align(units as usize * UNIT, 1).unwrap();
            let mut fresh = Arena::with_capacity(bin as usize * UNIT).unwrap();
            assert!(fresh.allocate(layout).is_ok(), "{units} units in {bin}");
            if bin > units {
                let mut short = Arena::with_capacity((bin - 1) as usize * UNIT).unwrap();
                assert!(
                    short.allocate(layout).is_err(),
                    "{units} units in {}",
                    bin - 1
                );
            }
        }
    }
}
