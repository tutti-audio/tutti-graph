//! The primitives the pool is built on: std's, or loom's under `--cfg loom`, so the models run
//! the shipped code. Nothing here has behaviour of its own except `ThreadSlot` and `Padded`.

#[cfg(loom)]
pub(crate) use loom::{
    hint::spin_loop,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering, fence},
    },
    thread::{Thread, current, park},
};
#[cfg(not(loom))]
pub(crate) use std::{
    hint::spin_loop,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering, fence},
    },
    thread::{Thread, current},
};
// Only the Linux and Android idle policy yields (`yielding_unix.rs`); elsewhere the import would
// be unused.
#[cfg(all(loom, any(target_os = "linux", target_os = "android")))]
pub(crate) use loom::thread::yield_now;
#[cfg(all(not(loom), any(target_os = "linux", target_os = "android")))]
pub(crate) use std::thread::yield_now;

/// How long a parked worker sleeps before it looks at the state again, in case a wake-up was
/// lost. Every wake-up the pool needs is sent with `unpark`, so the timeout is a backstop only.
#[cfg(not(loom))]
const PARK_BACKSTOP: std::time::Duration = std::time::Duration::from_millis(10);

/// Parks the current thread until an `unpark` token arrives (or, off loom, the backstop passes).
pub(crate) fn park_worker() {
    #[cfg(not(loom))]
    std::thread::park_timeout(PARK_BACKSTOP);
    #[cfg(loom)]
    park();
}

/// Locks `mutex`, taking the data of a poisoned one: a panic in a task never blocks the pool.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A value on its own cache lines, so a counter one thread writes does not share a line with
/// another.
#[derive(Debug, Default)]
#[repr(align(128))]
pub(crate) struct Padded<T>(pub(crate) T);

/// The handle of the thread that runs one worker, published once by the worker and read by the
/// thread that wakes it. Reading it never blocks off loom.
///
/// Reading it is an `Acquire` load of whether it was published, and publishing ends with the
/// `Release` store of that fact; no other synchronization joins the two threads. Under loom the
/// handle sits in a mutex (loom has no `OnceLock`) that only the thread that saw the flag takes,
/// so the model sees the same bare store and load as `OnceLock` gives.
#[derive(Debug, Default)]
pub(crate) struct ThreadSlot {
    #[cfg(not(loom))]
    thread: std::sync::OnceLock<Thread>,
    #[cfg(loom)]
    published: AtomicBool,
    #[cfg(loom)]
    thread: Mutex<Option<Thread>>,
}

impl ThreadSlot {
    /// Publishes the current thread as this slot's worker. A second call changes nothing.
    pub(crate) fn publish(&self) {
        #[cfg(not(loom))]
        let _ = self.thread.set(current());
        #[cfg(loom)]
        {
            let mut slot = lock(&self.thread);
            if slot.is_none() {
                *slot = Some(current());
            }
            drop(slot);
            self.published.store(true, Ordering::Release);
        }
    }

    /// Wakes the worker if it has published itself; never blocks.
    pub(crate) fn unpark(&self) {
        #[cfg(not(loom))]
        if let Some(thread) = self.thread.get() {
            thread.unpark();
        }
        #[cfg(loom)]
        if self.published.load(Ordering::Acquire) {
            let thread = lock(&self.thread).clone();
            if let Some(thread) = thread {
                thread.unpark();
            }
        }
    }
}
