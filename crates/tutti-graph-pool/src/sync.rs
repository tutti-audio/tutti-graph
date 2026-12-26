//! The primitives the pool is built on: std's, or loom's under `--cfg loom`, so the models run
//! the shipped code. Nothing here has behaviour of its own except `ThreadSlot` and `Padded`.

#[cfg(loom)]
pub(crate) use loom::{
    hint::spin_loop,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering, fence},
    },
    thread::{Thread, current, park},
};
#[cfg(not(loom))]
pub(crate) use std::{
    hint::spin_loop,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering, fence},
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

/// Locks `mutex`, taking the data of a poisoned one. Only the loom model of `ThreadSlot` locks.
#[cfg(loom)]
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
    /// Set while the worker is, or is about to be, parked: the wake-up reads it to pick whom to
    /// unpark.
    sleeping: AtomicBool,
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

    /// Parks the worker's thread unless `give_up` says there is something to do.
    ///
    /// The worker announces it sleeps, fences, and only then looks at what it waits for through
    /// `give_up`; a thread that produces what it waits for stores that, fences, and only then reads
    /// the announcement ([`wake`](Self::wake)). With a `SeqCst` fence between each pair one of the
    /// two sees the other, so a wake-up is never missed. The loom models
    /// `a_worker_that_registered_before_the_block_joins_it` and
    /// `a_sleeping_worker_is_woken_by_a_push` fail without either fence.
    pub(crate) fn sleep(&self, give_up: impl FnOnce() -> bool) {
        self.sleeping.store(true, Ordering::Release);
        fence(Ordering::SeqCst);
        if !give_up() {
            park_worker();
        }
        self.sleeping.store(false, Ordering::Relaxed);
    }

    /// Wakes up to `count` sleeping workers of `slots`; never blocks. The caller has stored what
    /// the workers wait for before the call.
    pub(crate) fn wake(slots: &[Self], count: usize) {
        if count == 0 {
            return;
        }
        fence(Ordering::SeqCst);
        let mut left = count;
        for slot in slots {
            if slot.sleeping.load(Ordering::Acquire) {
                slot.unpark();
                left -= 1;
                if left == 0 {
                    return;
                }
            }
        }
    }

    /// Wakes the worker if it has published itself; never blocks.
    fn unpark(&self) {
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

/// A value that one thread at a time reads or writes, ordered by the caller's own atomics.
#[derive(Debug)]
pub(crate) struct Exclusive<T> {
    #[cfg(not(loom))]
    value: std::cell::UnsafeCell<T>,
    #[cfg(loom)]
    value: loom::cell::UnsafeCell<T>,
}

// SAFETY: every access is `unsafe` and requires that no other thread accesses the value at the
// same time (see `with_mut`), so sharing the cell between threads is no more than sending `T`.
unsafe impl<T: Send> Sync for Exclusive<T> {}

impl<T> Exclusive<T> {
    pub(crate) fn new(value: T) -> Self {
        Self {
            #[cfg(not(loom))]
            value: std::cell::UnsafeCell::new(value),
            #[cfg(loom)]
            value: loom::cell::UnsafeCell::new(value),
        }
    }

    /// Runs `access` on the value.
    ///
    /// # Safety
    ///
    /// - No other thread reads or writes the value until `access` returns.
    /// - Every earlier access by another thread happens before this call.
    #[cfg(not(loom))]
    pub(crate) unsafe fn with_mut<R>(&self, access: impl FnOnce(&mut T) -> R) -> R {
        // SAFETY: the caller guarantees exclusive access for the call.
        access(unsafe { &mut *self.value.get() })
    }

    /// Runs `access` on the value, under loom's check that no access overlaps another.
    ///
    /// # Safety
    ///
    /// - No other thread reads or writes the value until `access` returns.
    /// - Every earlier access by another thread happens before this call.
    #[cfg(loom)]
    pub(crate) unsafe fn with_mut<R>(&self, access: impl FnOnce(&mut T) -> R) -> R {
        // SAFETY: the caller guarantees exclusive access for the call.
        self.value
            .with_mut(|pointer| access(unsafe { &mut *pointer }))
    }
}
