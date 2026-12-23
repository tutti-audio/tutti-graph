//! A cell that one participant at a time may use: the home of a node's processor.
//!
//! The graph proves that a node runs once per block, so no two participants of the pool are inside
//! one cell at once. The cell does not rely on that proof for memory safety: it holds an `AtomicBool`
//! that the guard sets on entry and clears on exit, and an entry that finds it set panics with a
//! named message. It never waits.

use crate::sync::{AtomicBool, Ordering};
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};

#[cfg(not(loom))]
type Value<T> = std::cell::UnsafeCell<T>;
#[cfg(loom)]
type Value<T> = loom::cell::UnsafeCell<T>;

/// A value that at most one participant uses at a time, through a guard.
///
/// It is `Sync` for `T: Send`: a thread that gets the guard has the value as if it were sent the value
/// for as long as it holds the guard, and the next guard sees every write of the last.
#[derive(Debug)]
pub struct ExclusiveCell<T> {
    inside: AtomicBool,
    value: Value<T>,
}

// SAFETY: the value is reached only through an `ExclusiveGuard`. A guard exists only after a
// `compare_exchange` of `inside` from false to true with `Acquire`, and ends with a `Release` store of
// false, so two guards never exist at once and a guard sees every write of the one before it. Handing
// the value to the thread that holds the guard needs no more than `T: Send`.
unsafe impl<T: Send> Sync for ExclusiveCell<T> {}

impl<T> ExclusiveCell<T> {
    /// A cell of `value`.
    #[must_use]
    pub fn new(value: T) -> Self {
        Self {
            inside: AtomicBool::new(false),
            value: Value::new(value),
        }
    }

    /// The guard of the cell, or `None` if another participant is inside. Never waits.
    pub fn try_lock(&self) -> Option<ExclusiveGuard<'_, T>> {
        self.inside
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()?;
        Some(ExclusiveGuard {
            cell: self,
            value: PhantomData,
            #[cfg(loom)]
            pointer: self.value.get_mut(),
        })
    }

    /// The guard of the cell.
    ///
    /// # Panics
    ///
    /// With the message "the cell is in use by another participant: a node runs once per block" if another
    /// participant is inside. It never waits for it to leave.
    #[must_use]
    #[expect(
        clippy::expect_used,
        reason = "the entry that asserts the once-per-block proof, with a named message, which the audio path takes for a node: a breach is a plan the verifier should have refused"
    )]
    pub fn lock(&self) -> ExclusiveGuard<'_, T> {
        self.try_lock()
            .expect("the cell is in use by another participant: a node runs once per block")
    }

    /// The value, through the one reference to the cell.
    pub fn get_mut(&mut self) -> &mut T {
        #[cfg(not(loom))]
        {
            self.value.get_mut()
        }
        #[cfg(loom)]
        {
            // SAFETY: `&mut self` is the only reference to the cell, so no guard exists.
            self.value.with_mut(|pointer| unsafe { &mut *pointer })
        }
    }
}

impl<T: Default> Default for ExclusiveCell<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T> From<T> for ExclusiveCell<T> {
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

/// The use of an [`ExclusiveCell`]: it dereferences to the value and gives the cell up when dropped.
///
/// It is `Sync` only for `T: Sync`, as std's `MutexGuard` is: a shared reference to the guard gives a
/// shared reference to the value on whichever thread has it.
///
/// ```
/// use tutti_graph_pool::ExclusiveCell;
///
/// fn shared<T: Sync>(_: &T) {}
/// let cell = ExclusiveCell::new(0u32);
/// shared(&cell.lock());
/// ```
///
/// A value that is `Send` and not `Sync` gives a guard that stays on one thread's references:
///
/// ```compile_fail,E0277
/// use tutti_graph_pool::ExclusiveCell;
///
/// fn shared<T: Sync>(_: &T) {}
/// let cell = ExclusiveCell::new(std::cell::Cell::new(0u32));
/// shared(&cell.lock());
/// ```
#[derive(Debug)]
pub struct ExclusiveGuard<'a, T> {
    cell: &'a ExclusiveCell<T>,
    // The guard lends the value as `&mut T` does, so it is `Sync` only when `T` is.
    value: PhantomData<&'a mut T>,
    #[cfg(loom)]
    pointer: loom::cell::MutPtr<T>,
}

impl<T> Deref for ExclusiveGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        #[cfg(not(loom))]
        {
            // SAFETY: this guard is the only one of the cell (see the `Sync` impl), and it borrows the guard.
            unsafe { &*self.cell.value.get() }
        }
        #[cfg(loom)]
        {
            // SAFETY: as off loom; loom checks that no other access overlaps this guard.
            unsafe { self.pointer.deref() }
        }
    }
}

impl<T> DerefMut for ExclusiveGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        #[cfg(not(loom))]
        {
            // SAFETY: this guard is the only one of the cell, and it is borrowed mutably.
            unsafe { &mut *self.cell.value.get() }
        }
        #[cfg(loom)]
        {
            // SAFETY: as off loom; loom checks that no other access overlaps this guard.
            unsafe { self.pointer.deref() }
        }
    }
}

impl<T> Drop for ExclusiveGuard<'_, T> {
    fn drop(&mut self) {
        self.cell.inside.store(false, Ordering::Release);
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::ExclusiveCell;

    #[test]
    fn a_guard_gives_the_value_and_the_next_guard_sees_its_writes() {
        let cell = ExclusiveCell::new(vec![1, 2]);
        cell.lock().push(3);
        assert_eq!(*cell.lock(), [1, 2, 3]);
    }

    #[test]
    fn an_entry_inside_another_guard_is_refused_and_a_released_cell_is_free_again() {
        let cell = ExclusiveCell::new(0u8);
        let guard = cell.lock();
        assert!(cell.try_lock().is_none());
        drop(guard);
        assert!(cell.try_lock().is_some());
    }

    #[test]
    #[should_panic(expected = "the cell is in use by another participant")]
    fn a_conflicting_lock_panics_with_the_named_message() {
        let cell = ExclusiveCell::new(0u8);
        let _first = cell.lock();
        let _second = cell.lock();
    }

    #[test]
    fn the_cell_is_shared_between_threads_that_take_turns() {
        let cell = std::sync::Arc::new(ExclusiveCell::new(0u32));
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let cell = std::sync::Arc::clone(&cell);
                std::thread::spawn(move || {
                    for _ in 0..1000 {
                        loop {
                            if let Some(mut guard) = cell.try_lock() {
                                *guard += 1;
                                break;
                            }
                            std::hint::spin_loop();
                        }
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(*cell.lock(), 4000);
    }
}
