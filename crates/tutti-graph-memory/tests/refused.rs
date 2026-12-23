//! A memory whose doubling the global allocator refuses grows by the range's size instead. The
//! binary has its own allocator, which refuses large arena blocks while a test asks it to.

// The arena's blocks are the global allocator's: under `--cfg loom` the models run alone.
#![cfg(not(loom))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use tutti_graph_memory::{AllocError, Memory, UNIT};

/// Refuses a zeroed allocation aligned to a unit (an arena's block) of more than this many bytes;
/// `usize::MAX` refuses none.
static REFUSE_ABOVE: AtomicUsize = AtomicUsize::new(usize::MAX);

struct Refusing;

// SAFETY: every call is `System`'s, or a refusal, which `GlobalAlloc` allows.
unsafe impl GlobalAlloc for Refusing {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if layout.align() == UNIT && layout.size() > REFUSE_ABOVE.load(Ordering::Relaxed) {
            return std::ptr::null_mut();
        }
        // SAFETY: the caller's contract, passed on.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract, passed on.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Refusing = Refusing;

fn unit_layout(n: usize) -> Layout {
    Layout::from_size_align(n * UNIT, 1).unwrap()
}

#[test]
fn a_refused_doubling_falls_back_to_the_ranges_size() {
    let mut memory = Memory::with_capacity(1024 * UNIT).unwrap();
    let _filled = memory.allocate(unit_layout(1024)).unwrap();
    // The doubling would be 1024 units; only 16 are given.
    REFUSE_ABOVE.store(16 * UNIT, Ordering::Relaxed);
    let small = memory.allocate(unit_layout(2));
    let large = memory.allocate(unit_layout(17));
    REFUSE_ABOVE.store(usize::MAX, Ordering::Relaxed);
    assert!(small.is_ok(), "{small:?}");
    assert_eq!(
        memory.capacity(),
        (1024 + 2) * UNIT,
        "the arena of the range's bin, 2 units"
    );
    assert_eq!(
        large.unwrap_err(),
        AllocError::Refused {
            capacity: 18 * UNIT
        },
        "17 units' bin is 18, past what is given"
    );
}
