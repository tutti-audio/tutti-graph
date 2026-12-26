# 6.8 Determinism

<a id="s6-8"></a>

This page answers whether the number of threads changes the sound. It does not: the same graph renders the same bits on the
calling thread alone and with seven workers.

**Renderer obligations.**
- <a id="x1"></a>X1 The pool and the renderer shall execute each task exactly once per block, and its operations in listed order on one
  thread. A task starts only after every task with an edge into it has completed, and their writes are visible to it.
- <a id="x2"></a>X2 An operation shall access only the buffers, lines and node state it names, each through a borrow of [R92](exclusion.md#r92) or [R115](exclusion.md#r115).
- <a id="x3"></a>X3 An operation's outputs shall be a function of its inputs' contents, its own private state and the cells it owns, each
  read at most once per block; never of the thread, the time or the thread count, and never of what an output buffer had
  before the call ([R79](../requirements/node-contract.md#r79)).
- <a id="x4"></a>X4 A multi-input operation shall fold its addends in the order the plan lists, as one sequential fold.
- <a id="x5"></a>X5 An operation shall read only values some operation wrote in this block, and a block shall complete (`for_each` returned)
  before the next block's state is cleared.

X1 and X5 are the pool's protocol ([R90](../requirements/pool.md#r90), [R91](../requirements/pool.md#r91)); [T5](determinism.md#t5) is conditional on them. *Test:* the loom models of [4.5](../requirements/pool.md#s4-5); X2 by [R92](exclusion.md#r92); X3 and
X4 by [R79](../requirements/node-contract.md#r79) and the sum of [6.3](block.md#s6-3), tested only through [T5](determinism.md#t5)'s renders.

<a id="t5"></a>**T5 (schedule independence).** Let the plan be accepted by `verify` (so the storage is safe,
[T7](../requirements/verifier.md#t7)), let the pool and renderer satisfy X1 to X5, and let each cell a node reads hold
one content through the block.

Then in every execution of a block, for any number of threads and any interleaving, every operation reads in every
buffer exactly the value its writer wrote; hence every output is the same bit for bit as in the serial execution.
*Proof.*

(a) No clobber: let `r` read a value `v`, and let an occupant `b` not containing `v` overlap `v`'s range; by
[D20](../model/storage.md#d20) the two are ordered by `⊲`.

If `b ⊲ v`, every touch of `b` comes before the writer of `v` under `≺`, which overwrites every cell
([D16](../model/program.md#d16), [R79](../requirements/node-contract.md#r79)). If `v ⊲ b`, `r` completes before the
write of `b` starts (X1).

An output value is never before anything under `⊲`, so no value written in the block overlaps it. Within one occupant, a
tie's input is consumed by the tying operation (V2), so no other reader sees it overwritten.

(b) Induction on a topological order of `≺`: each input cell holds the value its writer wrote (by (a) and X1), the fold
order is the plan's (X4) and the function is free of the schedule (X3).

(c) The order of every sum is fixed by the plan ([R12](../requirements/nodes-wires.md#r12)). ∎ [T5](determinism.md#t5)
does not cover floating-point behaviour inside an operation, processors that are not deterministic, or a cell written
while a block executes.

*Test* (`tutti-graph`): `random_graphs_render_the_analytic_figure_on_any_thread_count`; (`spec`):
`what_verify_accepts_simulates_like_the_serial_order`.

<a id="r33"></a>**R33.** A render shall be bit-identical at any thread count. One test compares 1 against `P` participants bit for bit.

*Test*
- (`pool`): `a_render_is_bit_identical_at_any_number_of_workers`;
- (`tutti-graph`): `single_thread_and_pool_renders_are_bit_identical`;
- `random_graphs_render_the_analytic_figure_on_any_thread_count`;
- (`render`): `lines_render_the_same_bits_at_any_participant_count`.

[R52](failure.md#r52), [R77](block.md#r77) and [R87](block.md#r87) above complete the renderer's surface: a render allocates nothing, across the adoption of an instance
(`a_render_allocates_nothing_with_in_place_ports_event_sums_delays_and_skipping_even_across_an_adoption`, [R34](../requirements/audio-thread.md#r34), [R39](../requirements/audio-thread.md#r39)).
