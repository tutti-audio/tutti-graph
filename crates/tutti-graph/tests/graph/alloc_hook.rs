//! The binary's allocator: [`AllocGate`], and a way for a test to run code of its own just before
//! one allocation of its thread, so that it can render in the middle of a call of the graph.

use crate::alloc_gate::AllocGate;
use std::alloc::{GlobalAlloc, Layout};
use std::cell::{Cell, RefCell};

thread_local! {
    /// The allocations left before the call, or `usize::MAX` if none is set.
    static LEFT: Cell<usize> = const { Cell::new(usize::MAX) };
    static CALL: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

pub(crate) struct Hooked;

// SAFETY: both methods forward to `AllocGate` with the caller's arguments unchanged. The call runs
// before the allocation, holds no borrow of these cells, and sets nothing that would run it again.
unsafe impl GlobalAlloc for Hooked {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        match LEFT.get() {
            usize::MAX => {}
            0 => {
                LEFT.set(usize::MAX);
                if let Some(call) = CALL.take() {
                    call();
                }
            }
            left => LEFT.set(left - 1),
        }
        // SAFETY: the caller's obligations for `alloc` are `AllocGate`'s.
        unsafe { AllocGate.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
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
    CALL.set(Some(Box::new(call)));
    LEFT.set(at);
    let result = run();
    LEFT.set(usize::MAX);
    drop(CALL.take());
    result
}
