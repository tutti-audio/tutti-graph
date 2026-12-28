//! The binary's allocator: [`AllocGate`], and a way for a test to run code of its own just before
//! one allocation of its thread, so that it can render in the middle of a call of the graph.

use crate::alloc_gate::AllocGate;
use std::alloc::{GlobalAlloc, Layout};
use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};

thread_local! {
    /// The allocations left before the call, or `usize::MAX` if none is set.
    static ALLOCATIONS_BEFORE_CALL: Cell<usize> = const { Cell::new(usize::MAX) };
    static HOOK: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
    /// The allocations and frees of this thread so far.
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
    static FREES: Cell<usize> = const { Cell::new(0) };
}

/// How many allocations and frees `run` made on this thread.
pub(crate) fn count_allocations<R>(run: impl FnOnce() -> R) -> (R, usize, usize) {
    let (allocations, frees) = (ALLOCATIONS.get(), FREES.get());
    let result = run();
    (result, ALLOCATIONS.get() - allocations, FREES.get() - frees)
}

pub(crate) struct HookedAllocator;

// SAFETY: both methods forward to `AllocGate` with the caller's arguments unchanged. The call runs
// before the allocation, holds no borrow of these cells, and sets nothing that would run it again.
// It does not unwind out of `alloc`: a panic in it aborts.
unsafe impl GlobalAlloc for HookedAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.set(ALLOCATIONS.get() + 1);
        match ALLOCATIONS_BEFORE_CALL.get() {
            usize::MAX => {}
            0 => {
                ALLOCATIONS_BEFORE_CALL.set(usize::MAX);
                if let Some(call) = HOOK.take()
                    && catch_unwind(AssertUnwindSafe(call)).is_err()
                {
                    std::process::abort();
                }
            }
            left => ALLOCATIONS_BEFORE_CALL.set(left - 1),
        }
        // SAFETY: the caller's obligations for `alloc` are `AllocGate`'s.
        unsafe { AllocGate.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        FREES.set(FREES.get() + 1);
        // SAFETY: the caller's obligations for `dealloc` are `AllocGate`'s.
        unsafe { AllocGate.dealloc(ptr, layout) }
    }
}

/// Runs `run`, and `call` on this thread just before allocation number `at` of it, from 0. A `run`
/// that makes no more than `at` allocations never runs `call`, which is then dropped.
pub(crate) fn call_at_allocation<R>(
    at: usize,
    call: impl FnOnce() + 'static,
    run: impl FnOnce() -> R,
) -> R {
    HOOK.set(Some(Box::new(call)));
    ALLOCATIONS_BEFORE_CALL.set(at);
    let result = run();
    ALLOCATIONS_BEFORE_CALL.set(usize::MAX);
    drop(HOOK.take());
    result
}
