# 4.3 The compiler

<a id="s4-3"></a>

These rules bind the compiler, which turns a graph into a plan. For example, a meter whose output nobody reads is still
called every block ([R74](#r74)).

<a id="r74"></a>**R74.** The compiler shall remove no node, operation or value.

Every node has exactly one `NodeCall`, ordered by `order` and placed in a task like any other, whether or not it has an
output port, an in-wire or an out-wire: a node with no outputs (a delay, meter or recorder) and a node whose outputs
nobody read run every block.

The only operation the compiler leaves out is the one a wire with one source and no slack would otherwise need. A value
with no reader keeps its place for its writer's task.

*Test* (`spec` verify): `a_node_with_no_outputs_has_exactly_one_node_call`.

<a id="r64"></a>**R64.** The dataflow strategy shall build the task graph only by three steps, each one pass:

1. contract each edge of the dataflow DAG between two vertices of `N` where `u` has one edge out and `v` one edge in
   ([D51](../model/tasks.md#d51)), dropping an empty chain;
2. take the transitive reduction of the edges the data edges induce between tasks ([D52](../model/tasks.md#d52));
3. give each task the rank of its b-level under the weights, ties by the key of the head ascending.

With `P` participants the pool dispatches by the task graph ([R91](pool.md#r91)). Weights affect only the priorities.

*Test*
- (`plan`): `a_weight_changes_the_priorities_and_no_task_edge_or_offset`;
- `the_critical_path_of_dataflow_is_the_critical_path_of_the_operations` (120 seeded graphs);
- (`spec`): `the_diamond_has_four_tasks_and_the_edges_between_its_layers`.

<a id="r113"></a>**R113.** The task graph shall hold its tasks, a task its head and its operations. A task with no
operation is refused (`EmptyTask`); a task's head is a vertex of `G` and no two tasks share one (`UnknownTaskHead`,
`DuplicateTaskHead`).

The successor table, the required counts and the priorities are made together by `TaskGraph::build`
([R146](compiler.md#r146)), so none is checked against another.

The verifier does not check that a task's head heads its chain, that the edges are reduced, or that the priorities are
b-levels; any of these changes only the speed of a render. The renderer builds the pool's `Schedule` from the task graph
once, on the control side.

*Test*
- (`spec`): `a_task_with_no_operation_is_refused`;
- `a_task_head_must_be_a_vertex_of_the_graph_and_have_one_task`;
- `edges_that_a_transitive_reduction_would_drop_are_accepted`;
- `the_priority_is_a_hint_and_any_ranks_are_accepted`;
- (`render`): `a_node_runs_after_every_node_wired_into_it_has_finished_the_block_at_any_participant_count`.

<a id="r146"></a>**R146.** `TaskGraph::build` shall be the only constructor of a task graph, and it shall make one that is acyclic and complete by
construction: each task is pushed after the tasks it waits for, through handles that only its own build can make, so
every edge leads to a later task; the successor table and the required counts are derived from the same edge lists.

So the verifier checks only what a strategy chose (the tasks, their operations and heads), and the pool's
`Schedule::from_offsets` is the one other check of a table, for a schedule built by hand.

*Test*
- (`spec`): `the_tables_of_a_task_graph_are_derived_from_its_edges`;
- `a_task_graph_counts_each_edge_into_a_task`;
- `the_tables_of_a_task_graph_are_derived_from_its_edges`;
- `the_tasks_edges_and_priorities_of_a_task_graph_rebuild_it`;
- the compile-fail doctest of `TaskGraph` (a handle cannot leave its build).

<a id="r114"></a>**R114.** A delay that several tasks read shall be made once, as the last operation of its feeder's task ([2.5](../model/tasks.md#s2-5),
placement), so the critical path of the task graph equals that of the operations. This is the compiler's choice, not
a check.

*Test* (`plan`): `a_shared_delay_is_at_the_end_of_the_task_of_its_feeder`;
`the_critical_path_of_dataflow_is_the_critical_path_of_the_operations`.

<a id="r29"></a>**R29.** The placement shall give each occupant one range of its arena, of exactly its length. Two occupants share memory
only when they are ordered by `⊲`.

*Test*
- (`spec` verify): `every_single_move_is_accepted_exactly_when_the_values_it_meets_are_ordered`;
- `two_values_that_are_live_together_in_one_place_are_refused`;
- `a_value_that_reaches_past_its_arena_is_refused`;
- `the_event_values_are_checked_for_overlap_too`.

<a id="r30"></a>**R30.** The dataflow strategy's placement shall never place an arena smaller than the heaviest antichain of `⊲` (a bound no safe
placement can beat), and the board reports its gap to that bound ([D65](../../../dev-guide/src/strategies/policy.md#d65)).

*Test* (`plan`): `the_diamond_needs_three_places_for_its_audio_values`;
`the_arena_of_dataflow_is_never_below_the_lower_bound_and_is_near_it` (it meets the exact bound on 98 of 100 small
graphs).

<a id="r119"></a>**R119.** The silence width shall be exactly the widest of the audio input ports with no wire, the
outputs and every audio value of the program ([D63](../model/storage.md#d63)), because a silent value is read through
the silence buffer ([D70](../model/boundary-types.md#d70)); 0 when there is none.

`Plan::verify` derives it and the plan keeps it ([D74](../model/plan.md#d74)); the draft stores none, so no draft can
state a wider or a narrower buffer, and the renderer reads the plan's width and does not widen it.

*Test* (`spec` verify): `the_silence_width_is_the_widest_port_or_value_of_the_graph`.

<a id="r70"></a>**R70.** The `Graph` shall build the weights of a compile: for each node, the measured process time of its last call, else `Weights::UNMEASURED`. It reads the readings at every commit. The compiler receives the weights as an argument and
reads no gauge. Reading the readings changes no `Topology`.

*Test*
- (`plan`): `a_node_that_was_never_measured_weighs_more_than_every_measured_time`;
- `only_a_node_call_has_a_weight_and_a_task_weighs_the_sum_of_its_operations`;
- `a_task_with_an_unmeasured_operation_is_unmeasured_and_measured_operations_add`.

<a id="r71"></a>**R71.** Weights shall affect the speed of a render and never its output: a plan built under any weights has the same
operations, values, task edges and placement, and renders the same bits, for any thread count and any commit between
blocks.

*Argument:* the chains, the reduced task edges and the placement are functions of the graph alone; the weights reach
only the priorities, which are hints ([D68](../model/boundary-types.md#d68)).

*Test* (`plan`): `two_plans_of_one_graph_under_different_weights_have_equal_programs`;
`a_weight_changes_the_priorities_and_no_task_edge_or_offset`. (`tutti-graph`): `a_commit_ordered_by_measured_times_renders_the_same_bits` (renders non-zero audio before and after, with no worker and with two).

<a id="r89"></a>**R89.** `compile` shall be a pure function of `(Topology, Lifetimes, Weights)` that returns a `Result`:
it takes no largest block ([R145](compiler.md#r145)).

It returns `CompileError::EventRateSaturated` for a graph with a saturated rate ([R140](event-rates.md#r140)),
`TooManyValues` or `TooManyNodes` for a graph that lowers to more values of a signal, or more nodes and outputs, than a
`u32` counts, `ArenaTooLarge` for one whose values of a signal take more planes or slots than a `u32` counts
([R149](../renderer/failure.md#r149)), and `CompileError::Verify` if the verifier refuses the compiler's own draft (a
compiler bug, survived and named).

It never panics on a graph a legal edit sequence made. It carries no state from an earlier compile: equal inputs give
equal plans.

*Test*
- (`plan`): `every_random_graph_compiles_to_a_plan`;
- `any_sequence_of_accepted_edits_compiles_to_a_plan`;
- `the_compiler_is_deterministic`;
- (`tutti-graph`): `a_rate_that_saturates_is_refused_at_compile_and_the_running_plan_stays`.

<a id="r145"></a>**R145.** A plan shall count audio in planes and events in slots, and hold for any largest block:
`compile`, `draft` and `Plan::verify` take no `MaxBlock`.

A plane is the samples of one channel for one block, so the renderer multiplies the plan's offsets and lengths by its
own `μ` for the audio arena and the silence buffer, and sizes the audio rings (`ℓ + μ`) and the event lines (`κ · (⌈ℓ/μ⌉ +
1)`) itself.

The memory limit, which depends on `μ`, is the `Graph`'s ([D62](../model/limits.md#d62)).

*Test* (`tutti-graph`): `a_graph_renders_the_same_bits_for_any_largest_block`.

<a id="t8"></a>**T8 (task graph construction).** (i) The graph of tasks over the chains is acyclic. (ii) Its transitive
reduction has the same reachability, so the same `≺`. (iii) The order of operations inside a task refines `≺`.

(iv) With every shared delay at the end of its feeder's task, the heaviest path of the task graph under the weights
equals the heaviest path of the operations.

*Proof.* (i) contracting an edge `(u, v)` of a DAG makes a cycle iff another path `u ⇝ v` of length at least 2 exists;
it would start with an out-edge of `u` other than `(u, v)`, and `u` has none. (ii) by definition of the reduction.

(iii) inside a task the operations follow the chain, so each read follows its write.

(iv) a task's operations run in sequence and every edge out of a task leaves from its last operation, so a path of tasks
is a path of operations with the same weight, and conversely. ∎

*Test* (`plan`): `the_critical_path_of_dataflow_is_the_critical_path_of_the_operations`; V2 is exercised by every
compile (`every_random_graph_compiles_to_a_plan`).

<a id="t9"></a>**T9 (equal-size placement).** For occupants of one size, the fewest places of any safe placement is the largest
antichain of `⊲` (Dilworth, T-c of [2.0](../../../dev-guide/src/general-problem.md#s2-0)). The stage design's left-edge colouring meets it for its interval order;
the dataflow strategy's best fit is a heuristic for the general order, measured against the bound on the board ([R30](compiler.md#r30)).

*Test* (`plan`): `the_arena_of_dataflow_is_never_below_the_lower_bound_and_is_near_it`; the board's exact-bound test (R124).

<a id="t10"></a>**T10 (scheduling bounds; from the literature, informative; see
[2.0](../../../dev-guide/src/general-problem.md#s2-0) G3 and S1).** Scheduling tasks with precedence on `P` participants
is NP-hard.

With `C` the longest weighted path and `W` the total weight: any schedule takes at least `max(C, W/P)`; any greedy list
schedule is within `2 − 1/P` of the optimum, including when workers arrive late (this is why the dispatcher is eager and
steals no work); the baseline's stages, each by longest-first, are within `4/3 − 1/(3P)` of the optimum for each stage.

*Test:* none; a bound from the literature (no simulator of makespan).
