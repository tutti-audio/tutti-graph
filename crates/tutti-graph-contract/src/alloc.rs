//! The allocator that counts, which [`process_does_not_allocate`] reads.
//!
//! This is the crate's one `unsafe`: an allocator can only be written as an `unsafe impl` of
//! [`GlobalAlloc`]. `assert_no_alloc` could not stand in for it. By default it ends the process
//! at an allocation, so a test learns nothing it can report, and the features that make it count
//! instead turn every gate of the whole build into a printed warning.
//!
//! [`process_does_not_allocate`]: crate::process_does_not_allocate
#![allow(unsafe_code, reason = "`GlobalAlloc` is an unsafe trait")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    // Const and without a destructor, so reading it from inside the allocator allocates nothing.
    static CALLS: Cell<u64> = const { Cell::new(0) };
}

/// The global allocator of a test binary that checks a node: the system's, counting its calls.
///
/// [`process_does_not_allocate`](crate::process_does_not_allocate) and
/// [`check_node`](crate::check_node) need it installed. Without it they fail with
/// [`Failure::AllocatorNotInstalled`](crate::Failure::AllocatorNotInstalled) rather than pass.
///
/// Each thread has its own count, so tests that run side by side do not count each other's.
///
/// # Examples
///
/// ```
/// use tutti_graph_contract::Counting;
///
/// #[global_allocator]
/// static ALLOCATOR: Counting = Counting;
///
/// # fn main() {
/// let before = Counting::calls_on_this_thread();
/// let buffer = std::hint::black_box(vec![0.0_f32; 64]);
/// drop(buffer);
/// // One allocation and one free.
/// assert_eq!(Counting::calls_on_this_thread() - before, 2);
/// # }
/// ```
#[derive(Clone, Copy, Debug, Default)]
pub struct Counting;

impl Counting {
    /// Returns how many times this thread has allocated, grown or freed memory.
    ///
    /// It stays zero in a binary that has not installed [`Counting`].
    ///
    /// # Examples
    ///
    /// See [`Counting`].
    #[must_use]
    pub fn calls_on_this_thread() -> u64 {
        CALLS.get()
    }
}

/// Whether [`Counting`] is the global allocator: an allocation of the crate's own moves the
/// count.
pub(crate) fn is_installed() -> bool {
    let before = Counting::calls_on_this_thread();
    drop(std::hint::black_box(Box::new(0_u8)));
    Counting::calls_on_this_thread() != before
}

fn count() {
    // `try_with`: a thread that is ending may free after its locals are gone.
    let _ = CALLS.try_with(|calls| calls.set(calls.get().wrapping_add(1)));
}

// SAFETY: every call goes to `System` with the arguments it came with, and counting touches a
// thread local that neither allocates nor unwinds.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller keeps `GlobalAlloc::alloc`'s conditions, which are `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: as in `alloc`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count();
        // SAFETY: `ptr` came from this allocator, so from `System`, with `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        // SAFETY: as in `dealloc`, and the caller keeps the conditions on `new_size`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The allocator of the library's test binary, which `cargo miri test --lib` runs.
    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    #[test]
    fn each_call_of_the_allocator_is_counted_and_the_memory_is_the_systems() {
        let before = Counting::calls_on_this_thread();
        let mut zeros = std::hint::black_box(vec![0_u8; 16]);
        assert_eq!(zeros, [0; 16]);
        zeros.reserve_exact(4_096);
        zeros.push(7);
        drop(std::hint::black_box(zeros));
        // Allocated zeroed, grown and freed.
        assert_eq!(Counting::calls_on_this_thread() - before, 3);
    }

    #[test]
    fn a_thread_does_not_count_anothers_calls() {
        let before = Counting::calls_on_this_thread();
        let theirs = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let start = Counting::calls_on_this_thread();
                    for n in 1..64 {
                        drop(std::hint::black_box(vec![1_u8; n]));
                    }
                    Counting::calls_on_this_thread() - start
                })
                .join()
                .expect("the thread ends")
        });
        assert_eq!(theirs, 126);
        // What spawning allocates on this thread, and not the 126 calls of the other.
        assert!(Counting::calls_on_this_thread() - before < 20);
    }
}
