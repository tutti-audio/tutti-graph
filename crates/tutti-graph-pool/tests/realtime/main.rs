//! The pool's real-time path: `for_each` and the workers that join a block allocate and free
//! nothing. The binary installs an allocator that counts the allocations and frees of the
//! threads that opted in while a window is open; a worker's last free of the pool's shared state,
//! after the pool is dropped, falls outside the window.

// These run the pool on real threads; under `--cfg loom` the pool's primitives are loom's and
// work only inside a model, so the loom build runs `tests/loom.rs` alone.
#![cfg(not(loom))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

mod for_each;

/// Whether the window is open: the allocations of opted-in threads count only while it is.
static WINDOW: AtomicBool = AtomicBool::new(false);
/// The allocations and frees counted in the window.
static COUNTED: AtomicUsize = AtomicUsize::new(0);

/// Each test takes it while it uses the window and the count, which are the binary's: `cargo test`
/// runs the tests on threads of one process.
static GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A test's use of the window. Dropping it stops counting the test's thread, which frees memory as
/// it ends, while another test's window may be open.
struct Gate(#[expect(dead_code, reason = "kept for its drop")] std::sync::MutexGuard<'static, ()>);

impl Drop for Gate {
    fn drop(&mut self) {
        COUNTS.with(|counts| counts.set(false));
    }
}

fn enter_gate() -> Gate {
    Gate(
        GATE.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

thread_local! {
    /// Whether this thread is one the window counts. Const-initialised: reading it allocates nothing.
    static COUNTS: Cell<bool> = const { Cell::new(false) };
}

/// Marks the current thread as one whose allocations the window counts.
fn opt_in() {
    COUNTS.with(|counts| counts.set(true));
}

fn record() {
    if WINDOW.load(Ordering::Relaxed) && COUNTS.with(Cell::get) {
        COUNTED.fetch_add(1, Ordering::Relaxed);
    }
}

struct Counting;

// SAFETY: every method forwards to `System` unchanged; the counting touches only statics and a
// const-initialised thread local, which allocate nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record();
        // SAFETY: the caller's obligations for `alloc` are `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record();
        // SAFETY: the caller's obligations for `dealloc` are `System`'s.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record();
        // SAFETY: the caller's obligations for `alloc_zeroed` are `System`'s.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record();
        // SAFETY: the caller's obligations for `realloc` are `System`'s.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;
