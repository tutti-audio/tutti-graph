//! Borrowing a shared buffer allocates and frees nothing: a borrow, its refusal, reading and
//! writing through it, and its end. The binary installs an allocator that counts the allocations
//! and frees of the threads that opted in while a window is open.

// The claim table's atomics are loom's under `--cfg loom`; the loom build runs the models alone.
#![cfg(not(loom))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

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

/// The allocations and frees `work` makes on this thread.
fn count_allocations(work: impl FnOnce()) -> usize {
    opt_in();
    COUNTED.store(0, Ordering::Relaxed);
    WINDOW.store(true, Ordering::SeqCst);
    work();
    WINDOW.store(false, Ordering::SeqCst);
    COUNTED.load(Ordering::Relaxed)
}

#[test]
fn borrowing_a_shared_buffer_allocates_and_frees_nothing() {
    let _gate = enter_gate();
    let mut arena = tutti_graph_memory::Arena::with_capacity(4096).unwrap();
    let allocation = arena.allocate(Layout::array::<f32>(256).unwrap()).unwrap();
    let shared = allocation
        .into_buffer::<f32>(256)
        .unwrap()
        .into_shared((0..=256).step_by(32));
    let made = count_allocations(|| {
        let input = shared.borrow(&shared.region(0..64));
        let mut output = shared.borrow_mut(&shared.region(64..128));
        output.copy_from_slice(&input);
        assert!(shared.try_borrow_mut(&shared.region(32..96)).is_err());
        assert!(shared.try_borrow(&shared.region(100..110)).is_err());
        drop((input, output));
        let mut all = shared.try_borrow_mut(&shared.region(0..256)).unwrap();
        all.fill(1.0);
    });
    assert_eq!(made, 0, "borrowing allocated or freed");
    arena.free(shared.into_buffer().into_allocation()).unwrap();
}

/// The counter sees an allocation made in the window: a passing test above is not a blind one.
#[test]
fn the_window_counts_an_allocation() {
    let _gate = enter_gate();
    let made = count_allocations(|| drop(std::hint::black_box(Box::new(1u8))));
    assert_eq!(made, 2);
}
