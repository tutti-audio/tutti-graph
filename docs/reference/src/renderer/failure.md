# 6.7 Failure, losses and readings

<a id="s6-7"></a>

This page says what happens when something goes wrong while playing: a node panics, a value is NaN, a queue is full. A node
that panics, for example, is silent from that block on and the rest of the graph plays.

<a id="r149"></a>**R149. Errors and panics.** A failure a caller's input can cause shall be a named error, and an error that refuses a value gives it back:
`Arena::free` and `Memory::free` give back an allocation another arena or memory made (`ForeignAllocation`),
`into_buffer` one too short for its values (`BufferTooLong`), and `Instance::free` the whole instance when the memory is
not its own.

`RateLimiter::new` refuses a ring memory cannot give (`RingTooLarge`, with the cause), `Io::new` a view that does not
hold the call (`IoError`), `Instance::new` a node with no state, a size past an address or a refused range
(`BuildError`, before it takes any memory), and `draft` a graph past what a `u32` counts (`CompileError`).

A broken contract shall be a named panic, as std's indexing and `RefCell::borrow` are: a port index from another
declaration ([R82](../requirements/node-contract.md#r82)), a claim over a conflicting claim ([R92](exclusion.md#r92)), a
cell entered twice ([R115](exclusion.md#r115)).

An `expect` stays only for an invariant the code proves, and its message names the proof. A `testing` helper may panic
on a caller's input when its doc says so.

*Test:* the traceability row of [R149](failure.md#r149).

<a id="r52"></a>**R52. Panic.** Each `process` and `wakes` call shall run inside the node's `Fuse` (`Fused::{Ran,
Panicked, AlsoPanicked, Skipped}` of `tutti_rt_panic`).

The first panic blows the fuse: that block's outputs are silence, the node's `has_panicked` reading is set, and the node
is skipped, with silent outputs, until the control side replaces it. The panic is counted and logged
([R132](panics-logs.md#r132), [R134](panics-logs.md#r134)).

The payload is moved into the node's state, a handle the control side drops ([D73](../model/delay-lines.md#d73)), so it
is never freed on the audio side.

*Test* (`tutti-graph`): `a_panicking_node_goes_silent_and_the_others_keep_rendering`; (`node`):
`a_panic_silences_the_node_from_that_block_on_and_counts_one_fault`.

<a id="r53"></a>**R53. NaN and infinity.** The graph preserves them through a sum and does not scan outputs in release.

*Test*
- (`tutti-graph`, `numeric.rs`):
  `a_nan_addend_gives_nan_wherever_it_stands_in_the_sum_and_leaves_the_other_frames_alone`;
- `a_sum_of_opposite_infinities_is_nan_and_of_one_infinity_and_a_finite_value_is_that_infinity`;
- `nan_infinity_and_subnormal_values_pass_through_every_operation_and_nothing_latches`.


<a id="r54"></a>**R54. Losses.** An item refused for room shall be counted where it happens, named and cumulative; a loss is never cleared
on read. The counts: events a push refused past a rate, for each node ([R139](../requirements/event-rates.md#r139)); log records lost in a node's slots or refused by a
full ring ([R131](panics-logs.md#r131)).

*Test*
- (`tutti-graph`): `a_ring_past_its_capacity_counts_what_it_refused`;
- `a_fifth_distinct_record_in_one_node_call_is_counted_lost`;
- `a_node_that_pushes_past_its_computed_rate_is_refused_at_the_push_and_counted_for_that_node`.

<a id="r69"></a>**R69.** The renderer shall measure the process time of a `NodeCall` on every block, with no sampling
decision, and publish it in the node's `NodeMetrics`; a block in which the node was skipped adds no sample.

The measurement is the wall time of the call, read from `web_time::Instant` before and after it: no clock is given to
the renderer, since a measured time is the real clock's by definition. The measurement allocates nothing and waits for
nothing.

*Test* (`render`): `every_block_publishes_a_call_time_of_at_least_the_time_the_call_lasted` (each call lasts at least a
known time, longer in each block, and each block's reading is at least that: a lower bound only, never a speed);
`a_block_that_skips_a_node_adds_no_sample_to_its_call_time`.


<a id="r98"></a>**R98.** The app shall drop the device stream, and with it the `Renderer`, first, and then the `Graph`. Dropping the
`ThreadPool` sets a stopped phase and unparks every worker, whose `run` then returns; the pool joins no thread it did not
start. The last instance shall be dropped on the control side.

*Test*
- (`pool`): `dropping_the_pool_returns_every_worker_from_run`;
- `workers_that_never_ran_a_block_return_at_once_when_the_pool_is_dropped`;
- (`render`) `the_last_instance_goes_back_to_the_control_side_when_the_renderer_is_dropped`.
