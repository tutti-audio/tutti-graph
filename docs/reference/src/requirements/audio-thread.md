# 4.7 The audio thread

<a id="s4-7"></a>

These rules say what the audio thread never does: allocate, free, lock, wait or log. A full queue, for example, refuses the
item and counts it.

<a id="r25"></a>**R25.** A full queue shall be counted, never waited on. A collection the audio thread fills is storage the control side made at a fixed capacity, or an inline `ArrayVec`.

*Test*
- (`tutti-graph`): `a_ring_past_its_capacity_counts_what_it_refused`;
- (`node`): `pushes_are_checked_against_the_blocks_frames_and_the_ports_capacity`;
- `a_push_past_the_rate_of_the_source_is_refused_at_the_push_and_returned`.

<a id="r34"></a>**R34.** The audio side shall never allocate, free, lock or wait.

The exceptions are the panic runtime's allocation of the payload's box when a `process` call panics
([R52](../renderer/failure.md#r52)), at most once per node, the pool's storage of a panic payload ([R90](pool.md#r90)),
neither of which is freed on the audio side, and the limited wait of a node for a block made in another process
([R42](node-contract.md#r42)).

*Test*
- (`tutti-graph`):
  `a_render_allocates_nothing_with_in_place_ports_event_sums_delays_and_skipping_even_across_an_adoption`;
- (`render`): `a_render_after_a_caught_panic_allocates_nothing_and_the_node_reads_silence`;
- `a_node_that_logs_through_the_renderer_allocates_nothing_and_its_records_reach_the_drain`;
- (`node` realtime): `every_entry_point_of_io_runs_without_allocating_at_f32`;
- `a_panicking_node_is_fused_and_the_calls_after_it_allocate_nothing`;
- (`pool` realtime): `for_each_allocates_and_frees_nothing_on_the_caller_or_the_workers`.

<a id="r35"></a>**R35.** Every loop on the audio side shall have a bound fixed when the plan or node is built: the plan's tasks and
operations, a port table of at most `MAX_PORTS_PER_KIND` entries, a capacity, the block length or a ring. Adoption has no
loop: it exchanges one pointer ([D73](../model/delay-lines.md#d73)).

*Test:* none; a rule checked in review of the source and by the `forbid` and `deny` lints of the render crates.


<a id="r36"></a>**R36.** The audio side shall never call `tracing`, `log` or a print macro; what it reports is a count or a gauge, and
what a node logs goes through `tutti-rt-log`'s macros into the participant's ring ([R127](../renderer/panics-logs.md#r127) to [R129](../renderer/panics-logs.md#r129)).

*Test* (`node`): `io_has_no_loss_counter_and_no_log`; (`tutti-graph`): `the_drain_hands_over_each_record_a_node_logged_once`; `deny.toml` bans the `tracing` crate from the dependency tree. A print macro is not observable (no test).


<a id="r37"></a>**R37.** Non-scalar state shall reach the audio side through `arc_lend` ([R17](nodes-wires.md#r17)). Scalars are `Param<U>` cells. Nothing the
audio side reads is an `ArcSwap`.

*Test:* none; by construction (no dependency on the arc-swap crate in any manifest).


<a id="r38"></a>**R38.** Memory safety shall never depend on an exact float result, and no index shall be derived from a sample.

*Test* (`tutti-graph`, `numeric.rs`): `nan_infinity_and_subnormal_values_pass_through_every_operation_and_nothing_latches` (sums, copies, delay lines, in-place ports and node calls; subnormals as data, in the flush-to-zero mode every participant renders in (R83)); `a_nan_addend_gives_nan_wherever_it_stands_in_the_sum_and_leaves_the_other_frames_alone`.


<a id="r39"></a>**R39.** `receive` (adopting an instance) shall be infallible by construction and free nothing: it exchanges one pointer ([D73](../model/delay-lines.md#d73)),
and the replaced instance goes back through the slot.

*Test*
- (`tutti-graph`):
  `a_render_allocates_nothing_with_in_place_ports_event_sums_delays_and_skipping_even_across_an_adoption`;
- `a_commit_frees_the_instances_the_renderer_gave_back_before_it_builds_the_next`;
- `commits_racing_renders_leave_one_instance_in_memory_and_each_is_adopted`.
