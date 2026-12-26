# `tutti-graph-pool`

<a id="s3-5"></a>

This crate is a thread pool for one job: run a fixed set of tasks, each after the ones it waits for, once per audio block.
Open this page before you change how threads wake, wait or hand out tasks.

The [diamond](../../../reference/src/model/diamond.md) is such a set: four tasks, where the last waits for two others.

The pool knows no graph: `Schedule::from_offsets(offsets, targets, priorities) -> Result<Schedule, ScheduleError>` is a
DAG of tasks with a priority each, and a `TaskIndex` is a position in it ([the
reference](../../../reference/src/requirements/pool.md)). The claimed ranges the renderer reads are
`tutti-graph-memory`'s `SharedBuffer` ([D77](../../../reference/src/graph/memory-limit.md#d77)).

`ThreadPoolBuilder::new()` takes nothing; `spin_budget`, `workers` and `spawn_handler` configure it and `build` returns
a `ThreadPool`, or `ThreadPoolBuildError` (more than `MAX_WORKERS`, or workers asked for with no spawn handler).
`ThreadPool::for_each(&mut self, &Schedule, work: impl Fn(TaskIndex) + Sync)` runs a schedule.

`ThreadPool::per_thread(make) -> PerThread<T>` makes one value for each participant, and `for_each_with_thread(&mut
self, &Schedule, &mut PerThread<T>, work: impl Fn(&mut T, TaskIndex) + Sync)` hands each task the value of the thread
that runs it ([R90](../../../reference/src/requirements/pool.md#r90),
[R144](../../../reference/src/requirements/pool.md#r144)).

`ExclusiveCell<T>` is `Sync` for `T: Send`: an `AtomicBool` and an `UnsafeCell`; `lock()` never waits and panics with
"the cell is in use by another participant: a node runs once per block" if another participant is inside, and the guard
clears the flag with `Release` ([R115](../../../reference/src/renderer/exclusion.md#r115)).

The pool and the memory own the graph's `unsafe`. `SpinBudget`: the caller yields after 250 µs and a worker leaves a
block after 15 µs by default, on a `web-time` monotonic clock, set when the pool is built (O26).

**Schedule.** `Schedule::from_offsets(offsets, targets, priorities)` checks, by named `ScheduleError`, that targets are in
range, that no task is its own successor, that the graph is acyclic and that the counts fit `u32`; it computes each
task's `required` count and the roots, and allocates the per-block state: one `AtomicU32` `pending` per task, a
`remaining` count and the ready queue.

**One block.** The caller stores the number of tasks into `remaining`, pushes the roots and wakes the workers. A
participant takes a ready task, runs it, and decrements `pending` of each successor (`AcqRel`).

The thread whose decrement brings a successor to zero owns it and stores `required` back before running it; no other
decrement can reach it this block, so the reset costs nothing more.

The owner continues with the ready successor of highest priority and pushes the others to the queue, then decrements
`remaining`. The block ends when `remaining` is 0.

**Queue.** A bounded multi-producer multi-consumer array queue (Vyukov), of capacity a power of two at least the number
of tasks and at least 2, allocated with the schedule. A push is never refused within a block, because no task is queued
twice.

It is lock-free but not wait-free: a compare-exchange that loses a race retries, so its loop has no bound fixed in
advance (C4 holds for every other loop of a block). Ready tasks are queued in the order found.

**Waiting.** The caller only spins, and runs tasks while it does. A worker spins within its `SpinBudget`, then parks
inside the block; a push of `k` ready tasks wakes at most `k` sleepers, and the latch wakes every sleeper at the end.
A worker whose task is begun by another participant first spins and parks again.
