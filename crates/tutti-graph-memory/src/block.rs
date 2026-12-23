//! The memory of an arena: one allocation of zeroed bytes, aligned to a unit.

use crate::arena::UNIT;
use core::ptr::NonNull;
use std::alloc::{Layout, alloc_zeroed, dealloc};

/// `len` bytes, zeroed when taken, aligned to [`UNIT`], freed when the block is dropped.
///
/// A block only owns the bytes: who may touch which of them is the arena's to say. Every view of
/// them comes from an [`Allocation`](crate::Allocation), whose ranges are disjoint.
#[derive(Debug)]
pub(crate) struct Block {
    base: NonNull<u8>,
    /// The layout it was allocated with; `None` for a block of no bytes, which allocates nothing.
    layout: Option<Layout>,
}

// SAFETY: a block is bytes and a pointer to them. It gives no access by itself: every read and
// write goes through an allocation of the arena, whose ranges are disjoint, or through the borrows
// of a shared buffer, which the claim table orders.
unsafe impl Send for Block {}
// SAFETY: as for `Send`: a shared block hands out only its base address.
unsafe impl Sync for Block {}

impl Block {
    /// `len` zeroed bytes, or `None` when the global allocator refuses them.
    pub(crate) fn new_zeroed(len: usize) -> Option<Self> {
        if len == 0 {
            return Some(Self {
                base: NonNull::without_provenance(const { core::num::NonZero::new(UNIT).unwrap() }),
                layout: None,
            });
        }
        let layout = Layout::from_size_align(len, UNIT).ok()?;
        // SAFETY: the layout has a size above zero.
        let base = NonNull::new(unsafe { alloc_zeroed(layout) })?;
        Some(Self {
            base,
            layout: Some(layout),
        })
    }

    /// The first byte, aligned to [`UNIT`].
    pub(crate) const fn base(&self) -> NonNull<u8> {
        self.base
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        if let Some(layout) = self.layout {
            // SAFETY: `base` came from `alloc_zeroed` with this layout, and a block is dropped once.
            unsafe { dealloc(self.base.as_ptr(), layout) };
        }
    }
}
