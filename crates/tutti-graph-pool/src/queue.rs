//! The ready queue: the tasks whose predecessors have all finished and that no thread has taken.

use crate::sync::{AtomicU32, AtomicUsize, Ordering, Padded};

/// One cell of the ring. `sequence` says whose turn it is: `position` for a push at that
/// position, `position + 1` for a pop of it, and `position + capacity` once popped.
#[derive(Debug)]
struct Cell {
    sequence: AtomicUsize,
    task: AtomicU32,
}

/// A bounded multi-producer multi-consumer FIFO of task numbers, over a ring of cells (Vyukov's
/// array queue). A push and a pop are each a few atomic operations and a compare-exchange retry
/// that fails only when another thread's push or pop of the same end succeeded, so neither
/// allocates, locks or waits for another thread to finish.
///
/// The capacity is a power of two of at least 2 and not below the number of tasks of the schedule
/// that owns the queue. A block pushes each task at most once and pops every one it pushes before
/// it ends (or the schedule drains the queue after an aborted block), so within a block a push
/// finds a free cell and is never refused.
#[derive(Debug)]
pub(crate) struct ReadyQueue {
    cells: Box<[Cell]>,
    mask: usize,
    /// The position of the next pop.
    head: Padded<AtomicUsize>,
    /// The position of the next push.
    tail: Padded<AtomicUsize>,
}

impl ReadyQueue {
    /// A queue that takes at least `tasks` items at once, or `None` if that capacity does not fit
    /// a `usize`.
    pub(crate) fn with_capacity(tasks: usize) -> Option<Self> {
        // At least 2: with one cell, `position + 1` would mean both pushed and popped.
        let capacity = tasks.max(2).checked_next_power_of_two()?;
        Some(Self {
            cells: (0..capacity)
                .map(|position| Cell {
                    sequence: AtomicUsize::new(position),
                    task: AtomicU32::new(0),
                })
                .collect(),
            mask: capacity - 1,
            head: Padded(AtomicUsize::new(0)),
            tail: Padded(AtomicUsize::new(0)),
        })
    }

    /// The number of items the queue takes at once.
    #[cfg(all(test, not(loom)))]
    pub(crate) fn capacity(&self) -> usize {
        self.cells.len()
    }

    /// Appends `task`, or gives it back if the queue is full.
    pub(crate) fn push(&self, task: u32) -> Result<(), u32> {
        let mut position = self.tail.0.load(Ordering::Relaxed);
        loop {
            // The mask keeps the position inside the cells; a queue with none refuses.
            let Some(cell) = self.cells.get(position & self.mask) else {
                return Err(task);
            };
            let sequence = cell.sequence.load(Ordering::Acquire);
            // Wrapping difference as a signed number: 0 the cell is free for this position,
            // negative the cell still has the item of one lap back (full), positive another
            // pusher took this position.
            let lead = sequence.wrapping_sub(position).cast_signed();
            if lead == 0 {
                match self.tail.0.compare_exchange_weak(
                    position,
                    position.wrapping_add(1),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        cell.task.store(task, Ordering::Relaxed);
                        cell.sequence
                            .store(position.wrapping_add(1), Ordering::Release);
                        return Ok(());
                    }
                    Err(current) => position = current,
                }
            } else if lead < 0 {
                return Err(task);
            } else {
                position = self.tail.0.load(Ordering::Relaxed);
            }
        }
    }

    /// Removes the oldest item, or `None` if the queue is empty or the oldest push has not
    /// finished.
    pub(crate) fn pop(&self) -> Option<u32> {
        let mut position = self.head.0.load(Ordering::Relaxed);
        loop {
            let cell = self.cells.get(position & self.mask)?;
            let sequence = cell.sequence.load(Ordering::Acquire);
            let lead = sequence
                .wrapping_sub(position.wrapping_add(1))
                .cast_signed();
            if lead == 0 {
                match self.head.0.compare_exchange_weak(
                    position,
                    position.wrapping_add(1),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        let task = cell.task.load(Ordering::Relaxed);
                        cell.sequence.store(
                            position.wrapping_add(self.mask).wrapping_add(1),
                            Ordering::Release,
                        );
                        return Some(task);
                    }
                    Err(current) => position = current,
                }
            } else if lead < 0 {
                return None;
            } else {
                position = self.head.0.load(Ordering::Relaxed);
            }
        }
    }

    /// Whether a push has claimed a position that no pop has taken: a sleeper's last look before
    /// it parks.
    pub(crate) fn has_items(&self) -> bool {
        self.tail.0.load(Ordering::Relaxed) != self.head.0.load(Ordering::Relaxed)
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::*;

    #[test]
    fn capacity_is_a_power_of_two_not_below_the_tasks() {
        for tasks in 0..70 {
            let queue = ReadyQueue::with_capacity(tasks).unwrap();
            assert!(queue.capacity() >= tasks.max(2));
            assert!(queue.capacity().is_power_of_two());
        }
    }

    #[test]
    fn as_many_pushes_as_the_tasks_are_never_refused_and_come_out_in_order_lap_after_lap() {
        for tasks in 1..40usize {
            let queue = ReadyQueue::with_capacity(tasks).unwrap();
            for lap in 0..5u32 {
                for task in 0..tasks as u32 {
                    assert_eq!(queue.push(task + lap), Ok(()), "{tasks} tasks, lap {lap}");
                }
                for task in 0..tasks as u32 {
                    assert_eq!(queue.pop(), Some(task + lap));
                }
                assert_eq!(queue.pop(), None);
                assert!(!queue.has_items());
            }
        }
    }

    #[test]
    fn a_full_queue_refuses_and_returns_the_item() {
        let queue = ReadyQueue::with_capacity(3).unwrap();
        for task in 0..queue.capacity() as u32 {
            queue.push(task).unwrap();
        }
        assert_eq!(queue.push(99), Err(99));
        assert_eq!(queue.pop(), Some(0));
        assert_eq!(queue.push(99), Ok(()));
    }

    #[test]
    fn producers_and_consumers_on_threads_lose_and_repeat_nothing() {
        const PER_PRODUCER: u32 = 2000;
        let queue = ReadyQueue::with_capacity(8).unwrap();
        let seen: Vec<AtomicU32> = (0..3 * PER_PRODUCER).map(|_| AtomicU32::new(0)).collect();
        let popped = AtomicU32::new(0);
        std::thread::scope(|scope| {
            for producer in 0..3u32 {
                let queue = &queue;
                scope.spawn(move || {
                    for item in 0..PER_PRODUCER {
                        let mut value = producer * PER_PRODUCER + item;
                        while let Err(back) = queue.push(value) {
                            value = back;
                            std::thread::yield_now();
                        }
                    }
                });
            }
            for _ in 0..2 {
                scope.spawn(|| {
                    while popped.load(Ordering::Relaxed) < 3 * PER_PRODUCER {
                        if let Some(value) = queue.pop() {
                            seen[value as usize].fetch_add(1, Ordering::Relaxed);
                            popped.fetch_add(1, Ordering::Relaxed);
                        } else {
                            std::thread::yield_now();
                        }
                    }
                });
            }
        });
        assert!(seen.iter().all(|count| count.load(Ordering::Relaxed) == 1));
    }
}

#[cfg(all(test, loom))]
mod loom_tests {
    use loom::sync::Arc;

    use super::*;

    /// Runs `model` with at most 3 preemptions: the retry loops of the models would otherwise
    /// make the number of branches outgrow loom's limit.
    fn check_bounded(model: impl Fn() + Sync + Send + 'static) {
        let mut builder = loom::model::Builder::new();
        builder.preemption_bound = Some(3);
        builder.max_branches = 20_000;
        builder.check(model);
    }

    /// Two pushers and a consumer: every pushed value comes out once and intact. The values are
    /// nonzero, so a pop that reads a cell before its push stored the value returns 0 and fails.
    /// The consumer reads a value only through the `Acquire` load of the cell's sequence, which
    /// pairs with the pusher's `Release` store of it.
    #[test]
    fn concurrent_pushes_and_a_pop_see_each_value_once_and_intact() {
        check_bounded(|| {
            let queue = Arc::new(ReadyQueue::with_capacity(3).unwrap());
            let pushers: Vec<_> = [[10, 11], [20, 21]]
                .into_iter()
                .map(|values| {
                    let queue = Arc::clone(&queue);
                    loom::thread::spawn(move || {
                        for value in values {
                            queue.push(value).expect("a push within capacity");
                        }
                    })
                })
                .collect();
            let mut popped = Vec::new();
            while popped.len() < 4 {
                if let Some(value) = queue.pop() {
                    popped.push(value);
                } else {
                    loom::thread::yield_now();
                }
            }
            for pusher in pushers {
                pusher.join().unwrap();
            }
            popped.sort_unstable();
            assert_eq!(popped, [10, 11, 20, 21]);
        });
    }

    /// A producer thread pushes three values through a two-cell ring, retrying while it is full,
    /// while a consumer thread and the main thread pop: the cell is reused under concurrency and
    /// each value is taken by one of the consumers only.
    #[test]
    fn concurrent_pops_and_a_reused_cell_take_each_value_once() {
        check_bounded(|| {
            let queue = Arc::new(ReadyQueue::with_capacity(2).unwrap());
            let producer = {
                let queue = Arc::clone(&queue);
                loom::thread::spawn(move || {
                    for value in [5u32, 6, 7] {
                        let mut value = value;
                        while let Err(back) = queue.push(value) {
                            value = back;
                            loom::thread::yield_now();
                        }
                    }
                })
            };
            let consumer = {
                let queue = Arc::clone(&queue);
                loom::thread::spawn(move || queue.pop())
            };
            let mut taken: Vec<u32> = consumer.join().unwrap().into_iter().collect();
            while taken.len() < 3 {
                if let Some(value) = queue.pop() {
                    taken.push(value);
                } else {
                    loom::thread::yield_now();
                }
            }
            producer.join().unwrap();
            taken.sort_unstable();
            assert_eq!(taken, [5, 6, 7]);
        });
    }
}
