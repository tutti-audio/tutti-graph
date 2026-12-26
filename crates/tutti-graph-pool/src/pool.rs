//! The pool: hands one run of a schedule to the caller and the workers that join.

use std::io;
use std::panic::resume_unwind;

use crate::cell::{ExclusiveCell, ExclusiveGuard};
use crate::dispatch::{BlockShared, Dispatch, PanicSlot, Worker};
use crate::idle::{Role, SpinBudget, SpinStep, SpinWait};
use crate::schedule::{Schedule, TaskIndex};
use crate::state::{BroadcastState, ONE_INSIDE, Phase};
use crate::sync::{Arc, AtomicPtr, AtomicU64, Ordering, Padded, ThreadSlot};

/// The error of building a [`ThreadPool`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ThreadPoolBuildError {
    /// More workers were asked for than a pool supports.
    #[error("{requested} workers requested, at most {max} are supported")]
    TooManyWorkers {
        /// The number asked for.
        requested: usize,
        /// The most the pool supports.
        max: usize,
    },
    /// Workers were asked for, but no spawn handler was set to start them.
    #[error("{workers} workers requested and no spawn handler to start them")]
    NoSpawnHandler {
        /// The number of workers asked for.
        workers: usize,
    },
    /// The spawn handler could not start a worker.
    #[error("worker {worker_index} was not started")]
    SpawnFailure {
        /// The number of the worker.
        worker_index: usize,
        /// The error the handler returned.
        #[source]
        source: io::Error,
    },
}

type SpawnHandler = Box<dyn FnMut(ThreadBuilder) -> io::Result<()> + Send>;

/// Chooses the settings of a [`ThreadPool`] and builds it.
///
/// The pool starts no thread itself. Give it a [`spawn_handler`](Self::spawn_handler) that does.
///
/// # Examples
///
/// A pool with two workers on ordinary threads:
///
/// ```
/// use std::time::Duration;
/// use tutti_graph_pool::{SpinBudget, ThreadPoolBuilder};
///
/// let pool = ThreadPoolBuilder::new()
///     .workers(2)
///     .spin_budget(SpinBudget::default().worker_leave_after(Duration::from_micros(50)))
///     .spawn_handler(|worker| {
///         std::thread::Builder::new()
///             .name(worker.name())
///             .spawn(move || worker.run())?;
///         Ok(())
///     })
///     .build()?;
/// assert_eq!((pool.workers(), pool.participants()), (2, 3));
/// # Ok::<(), tutti_graph_pool::ThreadPoolBuildError>(())
/// ```
#[must_use]
pub struct ThreadPoolBuilder {
    workers: usize,
    spin_budget: SpinBudget,
    spawn: Option<SpawnHandler>,
}

impl Default for ThreadPoolBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for ThreadPoolBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThreadPoolBuilder")
            .field("workers", &self.workers)
            .field("spin_budget", &self.spin_budget)
            .field("spawn", &self.spawn.as_ref().map(|_| ".."))
            .finish()
    }
}

impl ThreadPoolBuilder {
    /// The most workers a pool supports: 65535.
    pub const MAX_WORKERS: usize = u16::MAX as usize;

    /// Returns a builder for a pool with no worker and the default [`SpinBudget`].
    pub fn new() -> Self {
        Self {
            workers: 0,
            spin_budget: SpinBudget::default(),
            spawn: None,
        }
    }

    /// Sets how long idle threads keep looking for work before they give way.
    ///
    /// See [`ThreadPoolBuilder`] for an example.
    pub fn spin_budget(mut self, budget: SpinBudget) -> Self {
        self.spin_budget = budget;
        self
    }

    /// Sets the number of worker threads. The thread that calls `for_each` works too.
    ///
    /// The number is fixed once the pool is built. To change it, drop the pool and build another.
    ///
    /// See [`ThreadPoolBuilder`] for an example.
    pub fn workers(mut self, workers: usize) -> Self {
        self.workers = workers;
        self
    }

    /// Sets the function that starts each worker.
    ///
    /// It is called once per worker by [`build`](Self::build). It takes the worker's
    /// [`ThreadBuilder`] and runs [`ThreadBuilder::run`] on a thread of its own, which returns when
    /// the pool is dropped.
    ///
    /// The handler is `Send`, so the builder can move to the thread that builds the pool.
    ///
    /// The pool sets no thread priority or processor core: do that here, before `run`. Give workers
    /// a priority no lower than that of the calling thread. Otherwise the caller may wait a long
    /// time for a worker the system has interrupted.
    ///
    /// See [`ThreadPoolBuilder`] for an example.
    pub fn spawn_handler<H>(mut self, spawn: H) -> Self
    where
        H: FnMut(ThreadBuilder) -> io::Result<()> + Send + 'static,
    {
        self.spawn = Some(Box::new(spawn));
        self
    }

    /// Builds the pool, and hands each worker to the spawn handler.
    ///
    /// If the handler fails, the workers started so far are stopped.
    ///
    /// # Errors
    ///
    /// - [`ThreadPoolBuildError::TooManyWorkers`] for more than [`MAX_WORKERS`](Self::MAX_WORKERS)
    ///   workers.
    /// - [`ThreadPoolBuildError::NoSpawnHandler`] for workers without a spawn handler.
    /// - [`ThreadPoolBuildError::SpawnFailure`] if the handler returns an error.
    ///
    /// # Examples
    ///
    /// Workers need a handler to start them:
    ///
    /// ```
    /// use tutti_graph_pool::{ThreadPoolBuildError, ThreadPoolBuilder};
    ///
    /// assert!(ThreadPoolBuilder::new().build().is_ok());
    /// let error = ThreadPoolBuilder::new().workers(2).build().unwrap_err();
    /// assert!(matches!(error, ThreadPoolBuildError::NoSpawnHandler { workers: 2 }));
    /// ```
    pub fn build(self) -> Result<ThreadPool, ThreadPoolBuildError> {
        if self.workers > Self::MAX_WORKERS {
            return Err(ThreadPoolBuildError::TooManyWorkers {
                requested: self.workers,
                max: Self::MAX_WORKERS,
            });
        }
        let mut spawn = match self.spawn {
            Some(spawn) => Some(spawn),
            None if self.workers == 0 => None,
            None => {
                return Err(ThreadPoolBuildError::NoSpawnHandler {
                    workers: self.workers,
                });
            }
        };
        let registry = Arc::new(Registry {
            state: Padded(AtomicU64::new(
                BroadcastState::new(Phase::Idle, 0, 0).pack(),
            )),
            job: AtomicPtr::new(std::ptr::null_mut()),
            dispatch: Dispatch::default(),
            threads: (0..self.workers).map(|_| ThreadSlot::default()).collect(),
            spin_budget: self.spin_budget,
            panics: PanicSlot::default(),
        });
        // Dropped on an error below: it stops the workers handed out so far.
        let pool = ThreadPool { registry };
        if let Some(spawn) = spawn.as_mut() {
            for index in 0..self.workers {
                let worker = ThreadBuilder {
                    registry: Arc::clone(&pool.registry),
                    index,
                };
                spawn(worker).map_err(|source| ThreadPoolBuildError::SpawnFailure {
                    worker_index: index,
                    source,
                })?;
            }
        }
        Ok(pool)
    }
}

/// One worker that is not running yet.
///
/// The spawn handler moves it to a thread and calls [`run`](Self::run) there.
#[must_use = "a worker that is never run does nothing"]
pub struct ThreadBuilder {
    registry: Arc<Registry>,
    index: usize,
}

impl std::fmt::Debug for ThreadBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThreadBuilder")
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

impl ThreadBuilder {
    /// Returns the worker's number, from 0 up to the number of workers.
    #[must_use]
    pub fn index(&self) -> usize {
        self.index
    }

    /// Returns a name for the worker's thread, such as `tutti-graph-worker-0`.
    #[must_use]
    pub fn name(&self) -> String {
        format!("tutti-graph-worker-{}", self.index)
    }

    /// Runs the worker on the current thread until the [`ThreadPool`] is dropped.
    ///
    /// It waits, parked, between runs and joins each one. It takes no lock and allocates nothing.
    /// It returns at once if the pool is already gone.
    ///
    /// See [`ThreadPoolBuilder`] for an example.
    pub fn run(self) {
        let registry = &*self.registry;
        let Some(slot) = registry.threads.get(self.index) else {
            return;
        };
        slot.publish();
        let mut seen = None;
        loop {
            let word = registry.state.0.load(Ordering::Acquire);
            let state = BroadcastState::unpack(word);
            match state.phase {
                Phase::Stopped => return,
                Phase::Running if seen != Some(state.epoch) => {
                    let inside = BroadcastState::new(Phase::Running, state.epoch, state.inside + 1);
                    if registry
                        .state
                        .0
                        .compare_exchange_weak(
                            word,
                            inside.pack(),
                            Ordering::Acquire,
                            Ordering::Relaxed,
                        )
                        .is_ok()
                    {
                        seen = Some(state.epoch);
                        registry.join(self.index);
                    }
                }
                // The caller stores the state and then reads the slot's sleep flag; this
                // thread sets the flag and then reads the state, which `sleep` does after a
                // `SeqCst` fence. One of them sees the other, so the wake-up sent before this
                // thread slept is never missed. The loom models
                // `a_worker_that_registered_before_the_block_joins_it` and
                // `a_worker_that_registered_before_the_drop_returns` fail without the fences.
                Phase::Idle | Phase::Running | Phase::Finishing => {
                    slot.sleep(|| registry.state.0.load(Ordering::Acquire) != word)
                }
            }
        }
    }
}

/// What is shared between the pool, its caller and its workers.
#[derive(Debug)]
struct Registry {
    state: Padded<AtomicU64>,
    /// The caller's job, on its stack, while a block runs; null otherwise.
    job: AtomicPtr<Job<'static>>,
    dispatch: Dispatch,
    threads: Box<[ThreadSlot]>,
    spin_budget: SpinBudget,
    panics: PanicSlot,
}

/// The work of one block as a thread runs it, on the caller's stack.
struct Job<'a> {
    /// What a thread runs: its participant number, its side of the block and, for a worker, its
    /// slot.
    work: &'a (dyn for<'s> Fn(usize, Role, Option<&'s ThreadSlot>) + Sync),
}

impl std::fmt::Debug for Job<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Job").finish_non_exhaustive()
    }
}

impl Registry {
    /// Runs the current block's job on a worker that is counted inside it, and leaves.
    fn join(&self, index: usize) {
        /// Leaves the block, also if the job unwinds.
        struct Leave<'a>(&'a Registry);
        impl Drop for Leave<'_> {
            fn drop(&mut self) {
                self.0.state.0.fetch_sub(ONE_INSIDE, Ordering::Release);
            }
        }
        let _leave = Leave(self);
        let Some(slot) = self.threads.get(index) else {
            return;
        };
        // The compare-exchange that counted this worker `Acquire`d the caller's `Release` of the
        // state, which follows the store of `job`.
        let job = self.job.load(Ordering::Relaxed);
        // SAFETY: this worker is counted in `inside` of a `Running` state of the epoch it joined,
        // so the caller has stored `job` for that block and points it at a `Job` on its stack. The
        // caller neither clears `job` nor returns from `for_each`, which ends the `Job`'s
        // lifetime, until `inside` is 0 (`Latch::drop`), and this worker leaves the count only
        // after the last use of the reference, in `Leave::drop`.
        let job = unsafe { &*job };
        (job.work)(index, Role::Worker, Some(slot));
    }
}

/// Ends a block, also on unwind: moves to `Finishing`, wakes the workers asleep inside the block,
/// waits for the workers still inside, clears the job, puts the schedule back and moves to
/// `Idle`.
struct Latch<'a> {
    registry: &'a Registry,
    schedule: &'a Schedule,
    epoch: u32,
}

impl Drop for Latch<'_> {
    fn drop(&mut self) {
        let registry = self.registry;
        // No worker joins from `Finishing`. `AcqRel`: acquires the joins so far, releases the
        // caller's own writes.
        let mut word = registry.state.0.load(Ordering::Relaxed);
        loop {
            let finishing = BroadcastState::unpack(word).with_phase(Phase::Finishing);
            match registry.state.0.compare_exchange_weak(
                word,
                finishing.pack(),
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(current) => word = current,
            }
        }
        // A worker asleep inside the block leaves when it wakes, because the block is over (every
        // task finished, or it aborted): the caller stored that before this fence, and the worker
        // reads it after its own (`ThreadSlot::sleep`).
        ThreadSlot::wake(&registry.threads, usize::MAX);
        // The wait is for workers already inside, each of which leaves once it finishes the task
        // it is running: it is bounded by the longest task, never by a worker that has not entered.
        let mut spin_wait = SpinWait::new(Role::Caller, &registry.spin_budget, 0);
        loop {
            let state = BroadcastState::unpack(registry.state.0.load(Ordering::Acquire));
            if state.inside == 0 {
                break;
            }
            let _: SpinStep = spin_wait.spin(u32::from(state.inside));
        }
        registry.job.store(std::ptr::null_mut(), Ordering::Relaxed);
        self.schedule
            .counters()
            .release(self.schedule, registry.dispatch.is_aborted());
        let idle_state = BroadcastState::new(Phase::Idle, self.epoch, 0);
        registry.state.0.store(idle_state.pack(), Ordering::Release);
    }
}

/// Runs the tasks of a [`Schedule`] on the calling thread and on its workers.
///
/// The number of workers is fixed when it is built. Dropping the pool wakes every worker, whose
/// [`ThreadBuilder::run`] then returns. It joins no thread.
///
/// # Examples
///
/// See [`for_each`](Self::for_each) for an example.
#[derive(Debug)]
pub struct ThreadPool {
    registry: Arc<Registry>,
}

impl ThreadPool {
    /// Returns the number of workers the pool was built for.
    ///
    /// A worker whose thread has not started yet takes no part.
    #[must_use]
    pub fn workers(&self) -> usize {
        self.registry.threads.len()
    }

    /// Returns the most threads that run one schedule: the workers and the caller.
    #[must_use]
    pub fn participants(&self) -> usize {
        self.workers() + 1
    }

    /// Calls `work` once for every task of `schedule`, and returns when all have finished.
    ///
    /// A task starts only after every task it waits for has finished, and sees what they wrote. The
    /// calling thread works too, so with no worker it runs every task itself.
    ///
    /// The call allocates, frees and locks nothing. It never waits for a worker that has not
    /// joined. It does wait, spinning, for tasks already running on other threads, so it takes as
    /// long as the slowest of them. That is short only while the workers run at a priority no
    /// lower than the caller's. Apart from that waiting, its work is bounded by the number of
    /// tasks and edges.
    ///
    /// # Panics
    ///
    /// - Panics if another `for_each` is using `schedule`.
    /// - If `work` panics on any thread, the others stop taking tasks, and the first panic resumes
    ///   on the calling thread once they have left. The pool and schedule can be used again. The
    ///   message of a second panic in the same run is leaked on purpose, since freeing it would run
    ///   its destructor on a worker thread.
    ///
    /// # Examples
    ///
    /// Task 1 sees what task 0 wrote:
    ///
    /// ```
    /// use std::sync::atomic::{AtomicU32, Ordering};
    /// use tutti_graph_pool::{Schedule, TaskIndex, ThreadPoolBuilder};
    ///
    /// let schedule = Schedule::from_offsets(&[0, 1, 1], &[1], &[0, 0])?;
    /// let mut pool = ThreadPoolBuilder::new().build()?;
    /// let value = AtomicU32::new(0);
    /// pool.for_each(&schedule, |task| {
    ///     if task == TaskIndex::new(0) {
    ///         value.store(440, Ordering::Relaxed);
    ///     } else {
    ///         assert_eq!(value.load(Ordering::Relaxed), 440);
    ///     }
    /// });
    /// assert_eq!(value.into_inner(), 440);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn for_each(&mut self, schedule: &Schedule, work: impl Fn(TaskIndex) + Sync) {
        self.broadcast(schedule, |_| |task| work(task));
    }

    /// Creates one value for each thread of this pool, made by `make`.
    ///
    /// Use it for scratch space that a task changes without sharing it, with
    /// [`for_each_with_thread`](Self::for_each_with_thread), whose page has an example.
    pub fn per_thread<T: Send>(&self, mut make: impl FnMut() -> T) -> PerThread<T> {
        PerThread {
            cells: (0..self.participants())
                .map(|_| Padded(ExclusiveCell::new(make())))
                .collect(),
        }
    }

    /// Like [`for_each`](Self::for_each), but also lends each task the value of its thread.
    ///
    /// Each thread has its own value of `per_thread`, and runs one task at a time, so a task has
    /// the value to itself.
    ///
    /// # Panics
    ///
    /// As [`for_each`](Self::for_each), and if `per_thread` was made by a pool with another number
    /// of threads.
    ///
    /// # Examples
    ///
    /// Each thread counts the tasks it ran:
    ///
    /// ```
    /// use tutti_graph_pool::{Schedule, ThreadPoolBuilder};
    ///
    /// // Four tasks that wait for nothing.
    /// let schedule = Schedule::from_offsets(&[0, 0, 0, 0, 0], &[], &[0; 4])?;
    /// let mut pool = ThreadPoolBuilder::new().build()?;
    /// let mut counts = pool.per_thread(|| 0u32);
    /// pool.for_each_with_thread(&schedule, &mut counts, |count, _task| *count += 1);
    /// assert_eq!(counts.iter_mut().map(|count| *count).sum::<u32>(), 4);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn for_each_with_thread<T: Send>(
        &mut self,
        schedule: &Schedule,
        per_thread: &mut PerThread<T>,
        work: impl Fn(&mut T, TaskIndex) + Sync,
    ) {
        assert_eq!(
            per_thread.cells.len(),
            self.participants(),
            "the per-thread values are made by a pool with as many participants"
        );
        let (cells, work) = (&*per_thread.cells, &work);
        // A participant takes its value once for the block, and gives it up when it leaves.
        self.broadcast(schedule, |participant| {
            let mut local = PerThread::lock_participant(cells, participant);
            move |task| work(&mut local, task)
        });
    }

    fn broadcast<W: FnMut(TaskIndex)>(
        &mut self,
        schedule: &Schedule,
        enter: impl Fn(usize) -> W + Sync,
    ) {
        if schedule.is_empty() {
            return;
        }
        let registry = &*self.registry;
        let participants = registry.threads.len();
        let work = |participant: usize, role: Role, slot: Option<&ThreadSlot>| {
            registry.dispatch.execute_tasks(
                &Worker {
                    participant,
                    role,
                    slot,
                },
                &BlockShared {
                    threads: &registry.threads,
                    schedule,
                    budget: &registry.spin_budget,
                    panics: &registry.panics,
                },
                &enter,
            );
        };
        let job = Job { work: &work };
        let idle = BroadcastState::unpack(registry.state.0.load(Ordering::Acquire));
        debug_assert_eq!(
            (idle.phase, idle.inside),
            (Phase::Idle, 0),
            "for_each runs on an idle pool"
        );
        let epoch = idle.epoch.wrapping_add(1);
        schedule.counters().acquire();
        // The latch exists before anything of this block is visible to a worker: whatever
        // unwinds from here on, its drop waits for every worker inside, clears the job, puts the
        // schedule back and leaves the pool `Idle`, so no worker outlives the job on this stack.
        let latch = Latch {
            registry,
            schedule,
            epoch,
        };
        registry.dispatch.begin();
        schedule.counters().reset(schedule);
        // The lifetime of the job is erased to put it in the atomic; the latch keeps the
        // pointer from outliving it.
        registry.job.store(
            std::ptr::from_ref(&job).cast_mut().cast(),
            Ordering::Relaxed,
        );
        let running = BroadcastState::new(Phase::Running, epoch, 0);
        registry.state.0.store(running.pack(), Ordering::Release);
        // The caller takes one root; each other root may have a worker. A worker that sleeps
        // outside the block joins when woken (see `ThreadBuilder::run`); later pushes wake more.
        ThreadSlot::wake(&registry.threads, schedule.roots_slice().len() - 1);
        work(participants, Role::Caller, None);
        drop(latch);
        // The pool locks nothing to keep a panic and frees no payload: the only allocation is the
        // one made while panicking (SPEC R90), and a second payload is leaked, because dropping
        // it would run its destructor on a pool thread (SPEC R34).
        if let Some(payload) = registry.panics.take() {
            resume_unwind(payload);
        }
    }
}

/// One value for each thread of a pool.
///
/// [`ThreadPool::per_thread`] makes it, and [`ThreadPool::for_each_with_thread`] lends it to the
/// tasks.
#[derive(Debug)]
pub struct PerThread<T> {
    cells: Box<[Padded<ExclusiveCell<T>>]>,
}

impl<T> PerThread<T> {
    /// Returns every value, to read or change between runs.
    pub fn iter_mut(
        &mut self,
    ) -> impl ExactSizeIterator<Item = &mut T> + DoubleEndedIterator + core::iter::FusedIterator
    {
        self.cells.iter_mut().map(|cell| cell.0.get_mut())
    }

    /// The value of `participant`, a number below the length of `cells`: the pool numbers its
    /// threads from 0 to the worker count, and `for_each_with_thread` checked the length.
    #[expect(
        clippy::indexing_slicing,
        reason = "a participant number is below the number of participants, which `for_each_with_thread` checked against the length"
    )]
    fn lock_participant(
        cells: &[Padded<ExclusiveCell<T>>],
        participant: usize,
    ) -> ExclusiveGuard<'_, T> {
        cells[participant].0.lock()
    }
}

impl Drop for ThreadPool {
    /// Stops the pool: every worker is woken and its `run` returns. Joins nothing.
    fn drop(&mut self) {
        let registry = &*self.registry;
        let epoch = BroadcastState::unpack(registry.state.0.load(Ordering::Acquire)).epoch;
        let stopped = BroadcastState::new(Phase::Stopped, epoch, 0);
        registry.state.0.store(stopped.pack(), Ordering::Release);
        // The same pairing as in `for_each`; the loom model
        // `a_worker_that_registered_before_the_drop_returns` fails without the fence of `wake`.
        ThreadSlot::wake(&registry.threads, usize::MAX);
    }
}

// The pool moves to the thread that renders and is shared with the workers, and its builder moves
// to the thread that owns the executor.
const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    const fn send<T: Send>() {}
    send_sync::<ThreadPool>();
    send::<ThreadPoolBuilder>();
    send::<ThreadBuilder>();
    send_sync::<PerThread<u32>>();
    send_sync::<crate::Schedule>();
    send_sync::<crate::SpinBudget>();
    send_sync::<crate::ExclusiveCell<u32>>();
};
