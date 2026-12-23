//! The allocator of the test binaries that gate allocations with `assert_no_alloc`: the crates of
//! the workspace that have such a binary include this file by path.

use assert_no_alloc::{AllocDisabler, permit_alloc};
use std::alloc::{GlobalAlloc, Layout};

/// [`AllocDisabler`], which allows allocations and frees while the thread is panicking.
///
/// A panic under the gate must reach the test's report. libtest's panic hook allocates the message,
/// some of it while it holds std's backtrace lock; a refusal there goes to std's allocation-error
/// hook, which can wait for that lock forever, so the test would hang in place of failing.
pub(crate) struct AllocGate;

// SAFETY: both methods forward to `AllocDisabler`, which forwards to `System`, with the caller's
// arguments unchanged. `std::thread::panicking` allocates nothing.
unsafe impl GlobalAlloc for AllocGate {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if std::thread::panicking() {
            // SAFETY: the caller's obligations for `alloc` are `AllocDisabler`'s.
            permit_alloc(|| unsafe { AllocDisabler.alloc(layout) })
        } else {
            // SAFETY: the caller's obligations for `alloc` are `AllocDisabler`'s.
            unsafe { AllocDisabler.alloc(layout) }
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if std::thread::panicking() {
            // SAFETY: the caller's obligations for `dealloc` are `AllocDisabler`'s.
            permit_alloc(|| unsafe { AllocDisabler.dealloc(ptr, layout) });
        } else {
            // SAFETY: the caller's obligations for `dealloc` are `AllocDisabler`'s.
            unsafe { AllocDisabler.dealloc(ptr, layout) }
        }
    }
}
