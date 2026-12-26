# 4.5 The pool

<a id="s4-5"></a>

These rules bind the thread pool that runs a block's tasks. In the [diamond](../model/diamond.md), the two paths may run on
two threads, and the mixer starts only when both are done.

The pool executes a `Schedule`: a DAG of `n` tasks, built once per instance on the control side from the
`TaskGraph` (task `t` of the schedule is task `t` of the graph).

<a id="r90"></a>**R90.** `ThreadPool::for_each(&mut self, &Schedule, work: impl Fn(TaskIndex) + Sync)` and
`for_each_with_thread` ([R144](pool.md#r144)) shall be the pool's only public entries.

It shall run `work` for every task exactly once, each after every task with an edge into it, on the calling thread and
on every worker that joins before the block finishes, and return once every task has finished and no worker is still
inside `work`.

It shall never wait for a worker that has not entered and shall allocate nothing. A panic in `work` stops the block, the
counters and queue are reset so the schedule is usable again, and the caller resumes the panic after the latch.

The session's executor starts each worker through the builder's spawn handler; the pool starts no thread. A schedule
takes one `for_each` at a time; a second one at once panics by name.

*Test*
- (`pool`): the random-DAG test of `tests/pool/dag.rs` (fixed seed, 0, 1, 3 and 7 workers, 30 blocks each);
- `with_no_worker_the_caller_runs_every_task_on_its_own_thread_in_dependency_order`;
- `a_schedule_takes_another_block_after_a_block_that_panicked`;
- `many_consecutive_blocks_on_one_schedule_each_run_every_task_once`;
- `for_each_allocates_and_frees_nothing_on_the_caller_or_the_workers`.

<a id="r91"></a>**R91.** The dispatcher shall be eager, driven by the task graph and without work stealing: a task is taken only once every
task with an edge into it has finished; the caller does not leave while tasks remain. The budgets are times on a
clock; the loom models pass a clock that steps a fixed amount at each read.

*Test*
- (loom): `a_diamond_has_one_owner_of_its_join_who_sees_both_writes_and_the_counters_reset` and
  `a_fan_in_has_one_owner_who_sees_both_roots_writes_and_the_counters_reset` (each fails with `pending` decremented
  `Relaxed`);
- `concurrent_pops_and_a_reused_cell_take_each_value_once` (fails with the cell's sequence stored `Relaxed`);
- `a_sleeping_worker_is_woken_by_a_push` (fails without the fence in `sleep` or in `wake`);
- the arena's claim models ([6.5](../renderer/exclusion.md#s6-5)).

<a id="r144"></a>**R144.** `ThreadPool::per_thread(make)` shall make one value for each participant, and
`for_each_with_thread` shall hand each task `&mut` the value of the thread that runs it.

A thread runs one task at a time, so the value is the task's alone for its length: nothing is claimed, searched or
tried, and no "cannot happen" path remains. A `PerThread` made by a pool of another size is refused by name.

The renderer's log slots and ring of each participant are such values ([R128](../renderer/panics-logs.md#r128),
[R129](../renderer/panics-logs.md#r129)).

*Test* (`pool`): `a_task_gets_the_local_of_the_thread_that_runs_it`; (loom) `a_task_uses_the_local_of_its_own_thread_and_the_caller_sees_every_write_after_the_block`.
