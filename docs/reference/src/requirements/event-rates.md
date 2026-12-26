# 4.8 Event rates and the event memory

<a id="s4-8"></a>

These rules say how many events a port may give, and how much memory that takes. A port's *rate* is the most events it gives
in any stretch of one largest block. A node that declares 16, for example, has its 17th push in a block refused.

<a id="r138"></a>**R138.** An event output's rate shall be absolute or relative ([D72](../model/delay-lines.md#d72)).

The graph shall derive the rate of every event port in one pass in topological order: a sum's rate is the sum of its
sources' rates, with no ceiling, a delay and a copy keep the rate of their source, and an `EventInPlace` port's output
rate is `b + 1 × its tied input`.

The compiler shall size every event value, delay and line from these rates. The verifier shall derive them again by its
own pass, with `Rate`'s arithmetic and no code of the graph's, and hold the sizes of the draft to them.

*Test*
- (`spec`): `rates_follow_the_wires_through_sums_chains_and_in_place_ports`;
- `a_weighted_pair_of_inputs_matches_its_hand_figure_through_propagation`;
- `a_sum_of_event_wires_past_the_rate_of_one_output_is_accepted`;
- (`spec` verify): `an_event_output_of_the_wrong_rate_is_refused`;
- `a_sum_of_events_holds_the_sum_of_its_inputs`;
- (`node`): `a_relative_rate_is_its_constant_plus_each_factor_times_the_rate_of_its_input`;
- `the_rate_of_an_output_is_computed_from_the_rates_of_the_ports_it_names`;
- `a_rate_that_names_a_port_the_node_lacks_is_refused_by_the_check_by_name`;
- `a_rate_that_names_one_port_twice_is_refused_by_the_check_by_name`;
- (`plan`): `an_event_sum_past_the_capacity_of_one_output_compiles_with_its_total`;
- (`tutti-graph`): `rates_propagate_through_a_chain_and_a_sum_to_the_hand_figures`;
- `a_chord_generator_after_a_source_of_rate_kappa_has_rate_3_kappa_and_its_delayed_wire_loses_nothing`;
- `a_merger_of_two_inputs_has_the_sum_of_their_rates_and_its_delayed_wire_loses_nothing`;
- `a_transposer_after_a_source_of_rate_256_loses_nothing`;
- `events_merged_into_an_in_place_port_all_arrive_with_the_input_consumed_or_copied`;
- `an_edit_of_the_sources_rate_recomputes_the_rates_and_the_render_stays_exact_across_the_swap`.

The rate of an event source of a node with a final call is its stated rate plus the releases of the call
([R150](../graph/edits.md#r150)); everything sized or derived from the rate has that sum.

<a id="r139"></a>**R139.** An event past the rate of its port shall be refused at the push and returned to the node
(`PushError::Full`), and counted for that node; nothing is cut after the call.

The port keeps a ring of the frames of its last events, of a capacity at least its rate `κ`, made on the control side,
so a push allocates nothing: an event is refused when the `κ`th newest frame kept is within `μ` frames of it, which is
when it would be the `(κ + 1)`th in a window of `μ` frames, and a rate of 0 refuses every event.

The ring is carried across a swap of instances ([D80](../model/editing.md#d80)). The count is the node's
`NodeMetrics::refused_events`, cumulative and never cleared on read.

*Test*
- (`node`): `a_push_past_the_rate_of_the_source_is_refused_at_the_push_and_returned`;
- (`tutti-graph`): `a_node_that_pushes_past_its_computed_rate_is_refused_at_the_push_and_counted_for_that_node`;
- `events_past_the_rate_are_refused_and_counted_in_the_nodes_metrics` (its name and comment predate the push check; it
  pins the per-node count, exactly the second burst);
- (`node`): `a_ring_keeps_counting_the_frames_it_was_given_at_a_capacity_above_its_rate`;
- (`render`): `a_source_cannot_emit_its_rate_again_on_each_side_of_a_swap`,
  `a_node_new_to_the_plan_starts_with_an_empty_ring`;
- (`spec`): `a_draining_wire_adds_its_rate_at_its_sink_and_after_but_not_at_its_source`,
  `a_draining_wire_into_another_sink_changes_nothing_here`;
- (`plan`): `a_draining_wire_has_a_delay_of_its_own_and_sizes_the_line_but_not_the_push_limit_or_other_delays`,
  `a_draft_without_the_draining_wire_is_refused`, `a_draining_wire_from_a_removed_node_reads_a_line_nothing_feeds`,
  `a_draining_wire_with_no_line_has_no_delay`,
  `a_draining_wire_from_a_node_later_in_the_order_runs_before_that_node_feeds_its_line`,
  `a_delay_into_an_in_place_port_is_as_large_as_its_wire_while_a_draining_wire_widens_the_line`,
  `a_draining_wires_delay_runs_before_or_after_the_feed_of_its_line_but_never_beside_it`;
- (`tutti-graph`): `an_edit_that_lowers_a_relative_rate_refuses_none_of_the_events_its_earlier_inputs_bring`,
  `a_wire_made_longer_delivers_each_event_once`, `a_wire_made_shorter_delivers_each_event_once`,
  `a_new_wire_on_a_line_delivers_none_of_the_events_sent_before_it`,
  `a_disconnected_wire_delivers_the_events_already_on_its_line`,
  `a_source_added_again_shares_its_line_and_each_event_is_heard_once`,
  `a_line_hands_down_only_the_events_a_wire_still_delivers`,
  `a_draining_wires_delay_before_its_lines_feed_reads_the_grown_list_from_the_first_block`,
  `a_draining_wire_goes_with_its_sink`;
- (`spec`): `a_range_across_the_wrap_of_generations_holds_its_bounds`, `a_range_holds_its_bounds_and_nothing_outside`,
  `a_connected_wire_delivers_every_plan_from_its_first`;
- (`tutti-graph`): `a_lowered_rate_loses_no_event_on_a_line_across_the_swap`,
  `a_commit_while_the_old_events_are_on_the_line_keeps_their_wire`,
  `a_draining_wire_ends_once_its_events_have_left_the_graph_and_the_next_commit_sizes_down` (to the block: kept one
  block before its end, dropped at it).

Untested: the end to the frame (the model's), and `D` over a path of several retired-into nodes.

<a id="r140"></a>**R140.** A saturated rate shall be refused by name. `Rate` is the one place a rate is added or scaled, in saturating arithmetic. A
rate that reaches `usize::MAX` is too large for memory: the memory limit refuses the graph first ([R141](event-rates.md#r141)), and
`compile` returns `CompileError::EventRateSaturated { node }` for the first node, in key order, with such a port.

*Test*
- (`spec`): `a_rate_that_passes_usize_saturates_and_is_named`;
- (`spec`): `rates_follow_the_wires_through_sums_chains_and_in_place_ports`;
- (`tutti-graph`): `a_rate_that_saturates_is_refused_at_compile_and_the_running_plan_stays`.

<a id="r141"></a>**R141.** Event values, lines and lists shall live in the one memory beside the audio ([D77](../graph/memory-limit.md#d77)),
bounded by its limit and nothing else: no event size has a ceiling of its own; a sum, a delay, a line and a relative
rate are bounded by the memory, and only a declared absolute rate has the range of `FixedRate`.

A rate that saturates is refused at compile (`CompileError::EventRateSaturated`, [R140](event-rates.md#r140)).

*Test*
- (`tutti-graph`): `a_commit_the_memory_limit_cannot_place_is_refused_by_name_and_the_running_plan_stays`;
- (`render`): `an_event_line_has_rate_times_the_blocks_it_spans_plus_one_slots`;
- `an_event_line_of_a_rate_of_a_million_is_placed`.
