# 4.2 Timing and delay lines

<a id="s4-2"></a>

These rules say how paths of different latency are brought back into step. In the [diamond](../model/diamond.md), the path
of latency 64 is delayed by 192 frames to meet the path of latency 256.

<a id="r65"></a>**R65.** The order of nodes shall be the numeric order of their keys, which breaks the ties of the topological order (`Topology::topological_order`, Kahn's algorithm
over in-degrees counted with multiplicity, the ready node of smallest key first), so equal graphs give equal orders
whatever the history of edits. A program names a node by key and holds no node index.

*Test* (`spec`): `the_order_of_keys_is_numeric_whatever_the_order_of_adds`; (`plan`): `the_compiler_is_deterministic`.

<a id="r28"></a>**R28.** Latency compensation shall read only the Declaration's latency `λ`, which is processing latency only.

*Test* (`spec`): `arrivals_name_every_node_and_output_with_the_largest_latency_into_it`; (`tutti-graph`):
`latency_is_compensated_across_a_diamond_with_unequal_paths`.

<a id="r75"></a>**R75. Output alignment.** With `A = max { a(o) : o ∈ O }` (0 when `O` is empty), each output `o` gets a delay of `A − a(o)` frames after the sum
of its wires ([D59](../model/delay-lines.md#d59)), so the inputs of every output are in time with one another.

The delay reads a line of the output's own, which holds what the output was given over its last delay, and silence before
that. So an output that is new to the renderer and has a delay starts with that delay of silence, and so does one that
goes from no delay to one. A delay that grows plays silence for the frames the line no longer holds. An output whose
wires change plays what its line holds first, then the new sum, while it still has a wire: without one it is silent at
once.

An output has no out-wire, so its delay shifts no other node's arrival. Only outputs are aligned: a recorder or meter is
an ordinary node that stamps each reading with `Io::output_frame()`. One graph has one latency `A`; a destination that
needs another is another graph.

*Test* (`spec`): `a_delay_after_the_sum_at_an_output_is_the_alignment_less_the_arrival_of_the_output`;
`an_output_with_one_wire_is_delayed_on_a_line_of_its_own`;
`a_delayed_output_with_one_wire_needs_a_sum_of_its_own`.

<a id="t6"></a>**T6 (latency alignment is exact on direct paths).** Let `π = (n_0, …, n_j = n)` be a direct path with
`n_0` a node with no in-wire and `e_i = (n_{i−1} → n_i)`. Then `Σ_{i<j} λ(n_i) + Σ_{i≤j} s(e_i) = a(n)`.

Assume (P-a) a node's processing latency is its stated `λ`, and (P-b) a delay delays by exactly its length and every
other operation adds no latency.

Then an impulse that enters two start nodes at the same frame reaches the input of `n` along every direct path at the
same frame, `a(n)` frames later. *Proof.*

By induction on `j`: for `j = 0`, `a(n) = 0` and both sums are empty; for `j ≥ 1` the prefix has latency `a(n_{j−1})`
and the last wire adds `λ(n_{j−1}) + s(e_j)`, which is `a(n)` by the definition of slack; slack is non-negative because
`a(n)` is a maximum that includes `e_j`. ∎

(ii) For every output `o`, every direct path from a start node to `o` has accumulated latency, plus `s(o)`, equal to
`A`: by (i) the impulse reaches `o` after `a(o)`, and the output's delay adds `A − a(o) ≥ 0`.

(iii) Two nodes with a direct path to an output reach the outputs at the same output frame iff `Io::output_frame(n) + i =
Io::output_frame(m) + j` for the slots `i` and `j`; in particular two nodes with `a(n) = a(m)` have equal output frames.
*Proof.*

Both nodes run in one block, so `f` is one value; slot `i` of `n` carries what entered the start nodes at frame `f + i −
a(n)`, and the rest of its path has latency `A − a(n)`. ∎

*Test*
- (`tutti-graph`): `latency_is_compensated_across_a_diamond_with_unequal_paths`;
- `the_output_frame_follows_the_arrival`;
- (`node`): `every_node_of_a_diamond_records_f_plus_a_less_its_arrival`;
- `equal_arrivals_record_equal_frames_and_others_differ_by_the_difference`;
- `a_leaf_that_arrives_after_a_records_zero_in_the_first_blocks_and_f_less_the_excess_after`. (P-a) and (P-b) are not
  tested by the graph: (P-a) is the node contract's and (P-b) is the pool's delay, tested by (`tutti-graph`)
  `a_delay_line_of_a_new_length_keeps_every_frame_and_a_new_node_starts_new`.

<a id="r142"></a>**R142.** A latency shall be a `tutti_units::Latency`, range-checked to at most 2^32 − 1 frames
(`Latency::new` returns `None` past it), so an absurd latency cannot be declared and none needs a check of its size.

Arrivals and path latencies shall be summed in `u64`, in one place: a path through fewer than 2^32 nodes sums to fewer
than 2^64 frames, so a sum neither overflows nor saturates.

The graph shall refuse no latency and no arrival by its size: a long arrival makes long delay lines, and the memory
limit refuses those ([R102](../graph/memory-limit.md#r102), [R103](../graph/memory-limit.md#r103)).

*Test*
- (`spec`): `the_largest_latencies_chained_sum_exactly`;
- `a_path_longer_than_ten_seconds_at_192_khz_is_added_and_arrives_when_it_says`;
- `removing_a_wire_or_a_node_shortens_the_arrivals`;
- `an_event_wire_counts_in_the_arrival`;
- (`tutti-graph`): `latencies_that_sum_past_any_memory_are_refused_by_name_and_the_running_plan_stays`.

<a id="r105"></a>**R105.** There shall be one delay line per line source and one delay per length needed: wires and
outputs with the same source and the same slack share one delay, and wires of one source with different slack share one
line of the longest length.

A delay nobody needs, a delay of the wrong length and two delays of one `(line, length)` are refused.

*Test*
- (`plan`): `a_line_that_two_tasks_delay_is_one_line_and_one_delay`;
- `an_output_after_a_sum_costs_one_line`;
- (`spec`, verify): `a_delay_nobody_needs_is_refused`;
- `a_delay_of_the_wrong_length_leaves_the_needed_delay_missing`;
- `two_delays_of_one_line_and_length_are_refused`;
- (`plan`): `delaying_the_sum_and_delaying_each_wire_give_the_same_bits`.

<a id="r109"></a>**R109.** The feeder of a line shall be derived from its line source: the `NodeCall` of the node of a
`Source` source, or the `Sum` that records the port of an `Output` source. The plan records no feeder. A `Sum` records
the port it sums for.

The operation that writes the value at the source feeds the line, and a delay reads only the line, never the value of
its source; V2 orders each delay after its feeder.

*Test*
- (`plan`): `two_plans_of_one_graph_under_different_weights_have_equal_programs`;
- (`spec` verify): `a_delay_after_its_feeder_in_the_feeders_own_task_is_accepted`;
- `a_delay_beside_its_feeder_in_another_task_of_the_stage_is_refused`;
- `the_sum_of_an_output_feeds_its_line_and_each_delay_comes_after_it`;
- `the_line_of_an_outputs_sum_needs_a_sum_of_its_port`;
- `a_delay_on_a_line_the_graph_does_not_need_is_refused`.

The line table is derived ([D74](../model/plan.md#d74)), so a draft has no line to name wrongly.
