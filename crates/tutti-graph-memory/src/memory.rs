//! [`Memory`], a set of arenas that grows.

use crate::arena::{
    AllocError, Allocation, Arena, CapacityError, ForeignAllocation, UNIT, round_up_to_bin,
};
use core::fmt;
use std::alloc::Layout;

/// Zeroed memory that grows as it is used, as a `Vec` does: a set of [`Arena`]s, each fixed, with
/// every allocation inside one of them.
///
/// [`allocate`](Self::allocate) tries the arenas in the order they were added. When none has a free
/// range for the size, it adds an arena at least as large as all the others together, and at least
/// large enough for the range, so a memory that grows to `n` bytes holds about `log2(n)` arenas.
/// The new arena is clipped to the room under the [limit](Self::set_limit) and to `u32::MAX` units,
/// and is only the range's size when the global allocator refuses the larger one. An arena that
/// would pass the limit is never added, and the allocation is refused by name.
///
/// Besides its capacity, each arena keeps bookkeeping on the heap of two records of about 32 bytes
/// for each unit, up to about 4 MiB for an arena of [`MAX_ALLOCATIONS`](crate::MAX_ALLOCATIONS)
/// units or more; the limit counts the capacity only.
///
/// [`Memory::new`] takes no memory; [`with_capacity`](Self::with_capacity) and
/// [`try_reserve_range`](Self::try_reserve_range) add an arena up front. An arena with nothing allocated is
/// given back by [`shrink_to`](Self::shrink_to) and [`shrink_to_fit`](Self::shrink_to_fit), never
/// on its own.
///
/// Every call takes `&mut self`: one thread allocates, frees and grows. Growing allocates from the
/// global allocator, so it belongs to a thread that may; what reads the ranges never sees it.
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
    /// A memory with no arena and no limit. It takes no memory until the first allocation.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            arenas: Vec::new(),
            limit: None,
        }
    }

    /// A memory with one arena of at least `capacity` bytes, and no limit.
    ///
    /// # Errors
    ///
    /// The [`CapacityError`] of [`Arena::with_capacity`].
    pub fn with_capacity(capacity: usize) -> Result<Self, CapacityError> {
        Ok(Self {
            arenas: vec![Arena::with_capacity(capacity)?],
            limit: None,
        })
    }

    /// Caps the bytes the arenas may hold together at `limit`, or lifts the cap with `None`. A
    /// limit below the present capacity takes nothing away: the memory only stops growing.
    pub const fn set_limit(&mut self, limit: Option<usize>) {
        self.limit = limit;
    }

    /// The cap on the bytes the arenas may hold together, if one is set.
    #[must_use]
    pub const fn limit(&self) -> Option<usize> {
        self.limit
    }

    /// A range for `layout`, zeroed, from the first arena that has one, or from a new arena when
    /// none does. See [`Arena::allocate`] for what a range is.
    ///
    /// # Errors
    ///
    /// [`AllocError::Alignment`] for an alignment past a [`UNIT`]; [`AllocError::NoRoom`] when no
    /// arena has the range and no arena that gives it fits under the limit or within `u32::MAX`
    /// units; [`AllocError::TooManyAllocations`] in place of that when every arena holds
    /// [`MAX_ALLOCATIONS`](crate::MAX_ALLOCATIONS); [`AllocError::Refused`] when the global
    /// allocator gives no arena for it.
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

    /// A range for each of `layouts`, in order, or none of them: when one is refused, the ranges
    /// already taken are freed. Arenas added on the way stay, empty, until a shrink.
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
                        debug_assert!(freed.is_ok(), "this memory made each allocation above");
                    }
                    return Err(error);
                }
            }
        }
        Ok(taken)
    }

    /// Whether `allocation` is a range of an arena of this memory.
    #[must_use]
    pub fn owns(&self, allocation: &Allocation) -> bool {
        self.arenas.iter().any(|arena| arena.owns(allocation))
    }

    /// Takes `allocation` back to the arena it came from.
    ///
    /// # Errors
    ///
    /// [`ForeignAllocation`], which gives `allocation` back, if no arena of this memory made it.
    pub fn free(&mut self, allocation: Allocation) -> Result<(), ForeignAllocation> {
        match self.arenas.iter_mut().find(|arena| arena.owns(&allocation)) {
            Some(arena) => arena.free(allocation),
            None => Err(ForeignAllocation(allocation)),
        }
    }

    /// Makes sure one range of `len` bytes can be allocated without growing: adds an arena for it,
    /// as [`allocate`](Self::allocate) would, unless an arena already gives a range that long.
    ///
    /// Unlike `Vec::try_reserve`, it reserves one range, not room beside the ranges already
    /// allocated: two calls for `len` reserve one range of `len`, as the first one's arena already
    /// gives it.
    ///
    /// # Errors
    ///
    /// [`AllocError::NoRoom`] when no arena that gives it fits under the limit or within
    /// `u32::MAX` units, and [`AllocError::Refused`] when the global allocator gives none.
    pub fn try_reserve_range(&mut self, len: usize) -> Result<(), AllocError> {
        let units = units_for(len);
        if self.arenas.iter().any(|arena| arena.can_allocate(units)) {
            return Ok(());
        }
        let arena = self.arena_to_grow_by(units, len)?;
        self.arenas.push(arena);
        Ok(())
    }

    /// Gives back arenas with nothing allocated, taking them largest first and passing over one
    /// that would leave less than `min_capacity`.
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

    /// Gives back every arena with nothing allocated.
    pub fn shrink_to_fit(&mut self) {
        self.shrink_to(0);
    }

    /// The capacity of every arena together, in bytes.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.arenas.iter().map(Arena::capacity).sum()
    }

    /// The bytes of the live allocations, in every arena together.
    #[must_use]
    pub fn allocated(&self) -> usize {
        self.arenas.iter().map(Arena::allocated).sum()
    }

    /// The longest range [`allocate`](Self::allocate) can give now without growing, in bytes.
    #[must_use]
    pub fn largest_free(&self) -> usize {
        self.arenas
            .iter()
            .map(Arena::largest_free)
            .max()
            .unwrap_or(0)
    }

    /// How many arenas the memory holds now.
    #[must_use]
    pub fn arena_count(&self) -> usize {
        self.arenas.len()
    }

    /// Makes an arena that gives a range of `units`, for the caller to add: as large as every arena together and at least
    /// the units' bin, clipped to the room under the limit and to `u32::MAX` units. When the
    /// global allocator refuses that size, or it is past what a `usize` counts in bytes, it tries
    /// once more with the units' bin alone. `requested` is the size asked for, in bytes, for the
    /// error.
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
