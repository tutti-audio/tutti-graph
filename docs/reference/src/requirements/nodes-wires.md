# 4.1 Nodes, wires and summing

<a id="s4-1"></a>

These rules say which wires are allowed and what a port with several wires hears. For example, two mono sources wired into
one input are added together, in the order of their node keys, whichever was connected first.

<a id="r6"></a>**R6.** Every node shall be a `Node<F>` for one `F`, the graph's float type; `Processor<F>`, `Io<F>`, `Renderer<F>`,
`Instance<F>` and the buffers share it; `Draft` and `Plan` hold no `F`. Units are `f64`; node data is generic over
`F`.

*Test:* none; by construction (types).

<a id="r7"></a>**R7.** `Declaration::audio_input` and `audio_output` shall each take a `ChannelMap`; the graph shall not derive a port's
width from anything else.

*Test:* none; by construction (types).

<a id="r8"></a>**R8.** The graph shall check a node's `Declaration` when it accepts the node (`Graph::add`, and the node
rig of the `testing` module) and refuse with `PrepareError::Declaration(TooManyPorts)` a declaration with more than
`MAX_PORTS_PER_KIND` ports of one kind on one side.

A port index is a `u8` with no public constructor.

Adding a port returns its index, and returns one for a port past the bound too, but the check then refuses the
declaration; a declaration that passes has exactly the ports it was given, at most `MAX_PORTS_PER_KIND` of a kind, and
its `indices` and `iter` list the same indices the port calls returned.

So an index reaches a processor only through a declaration that passed the check, and a port past the bound cannot be
used.

*Test*
- (`node`): `max_ports_per_kind_pass_the_check_and_one_more_is_refused`;
- `adding_a_port_never_refuses_before_the_check`;
- `the_port_past_the_bound_gets_an_index_but_the_check_refuses_every_kind`;
- `the_node_rig_refuses_a_declaration_that_fails_the_check_with_the_prepare_error`;
- `the_index_a_port_gets_when_added_is_the_one_the_finished_declaration_lists`;
- `indices_are_refused_unless_the_count_is_n`. *Test* (`graph`):
  `a_declaration_that_fails_its_check_is_refused_by_name_and_the_node_comes_back`.

<a id="r10"></a>**R10.** A node that changes width shall state different input and output maps. The graph never guesses a dry path.

*Test:* none; by construction (a wire needs equal maps, [R11](nodes-wires.md#r11)).

<a id="r68"></a>**R68.** A node key is a `NodeKey(u64)` supplied by the caller: the session allocates it and persists
it, and an app never chooses one. The graph shall refuse a key already in the `Topology` (a node or an output) with
`DuplicateNode`.

The order of `K` is the numeric order of the `u64`; it gives the sum order ([R12](nodes-wires.md#r12)), the event order
([R16](nodes-wires.md#r16)) and the order of nodes ([R65](timing-lines.md#r65)). One call, `add_node`, enters a node for
a load, an undo or a redo.

There is no `replace`: the session removes the node and adds the new one under the key.

*Test* (`spec`): `a_duplicate_node_is_refused_across_nodes_and_outputs`; `the_order_of_keys_is_numeric_whatever_the_order_of_adds`.

<a id="r59"></a>**R59.** Nodes shall communicate only through ports. Two nodes may share state outside the graph only through a carrier
whose result does not depend on which runs first, as the feedback ring does ([1.6](../introduction/boundary.md#s1-6)). Any other shared mutable state is
unordered on the pool and shall be shared through a wire or be one node.

*Test:* none; a rule on node authors, which the graph cannot observe.


<a id="r11"></a>**R11.** A wire shall join an output port to an input port only when their `ChannelMap`s are equal. Every other pair,
including equal widths with different maps, shall be refused at the call with `ChannelMismatch`, which names both
maps. The graph never inserts a fold, a mix or a conversion; the app places a fold node itself.

*Test* (`spec`): `only_equal_channel_maps_join`; `connect_adds_no_node`.

<a id="r12"></a>**R12.** Several wires into one input port shall sum in an order that depends on the `Topology` as a
value and not on the history of edits or the thread count: the wires of the port ordered by source port `(node key, port
index)`.

For audio the input is the left fold in `F` over the sound addends in that order, `y = (…(x_1 + x_2) + … + x_k)`,
starting from the first sound addend, over one flat `Sum` however many sources ([D70](../model/boundary-types.md#d70));
every addend is added, a NaN addend gives NaN ([R53](../renderer/failure.md#r53)), a lone −0.0 or −0.0 added to −0.0
gives −0.0, and +0.0 with −0.0 in either order gives +0.0.

A silent addend is left out of the fold, and a sum that leaves one out adds +0.0 to its result, so it sums as a node
writing +0.0 would.

For events the input is the merge of the sources' sorted event outputs, ties to the lower source
([R16](nodes-wires.md#r16)). A node never sums.

*Test*
- (`tutti-graph`, `numeric.rs`):
  `a_hundred_sources_into_one_port_sum_as_one_left_fold_in_key_order_whatever_the_order_of_the_edits`;
- `the_ports_of_one_node_sum_in_the_order_of_their_indices_after_the_node_of_a_lower_key`;
- `a_sum_of_a_positive_and_a_negative_zero_is_positive_in_either_order`;
- `a_nan_addend_gives_nan_wherever_it_stands_in_the_sum_and_leaves_the_other_frames_alone`;
- `a_sum_of_opposite_infinities_is_nan_and_of_one_infinity_and_a_finite_value_is_that_infinity`;
- (`tutti-graph`, `silence.rs`) `a_silent_addend_sums_as_positive_zero_in_either_place`;
- `a_running_negative_zero_summed_with_a_skipped_node_is_positive_zero`.


<a id="r13"></a>**R13.** The `Topology` shall hold structure only: the nodes with their Declarations, the outputs with
their maps and the wires. It has no field for a gain, range, fade, mode, mix, smoothing, driver, delay, render
configuration or limit.

Its wires are one ordered set; a private index derives from it the sources of each input port in sum order and each
node's successors and predecessors, and the edits change both together.

*Test* (`spec`): `a_topology_is_a_value_of_its_structure_not_of_the_order_of_its_edits`; fields are private (by construction).

<a id="r14"></a>**R14.** A wire shall never close a cycle: `connect` refuses it at the call with `Cycle`, naming the wire, and leaves the
`Topology` unchanged. A loop in a sound is two nodes around a carrier outside the graph ([R59](nodes-wires.md#r59)).

*Test*
- (`spec`): `a_cycle_is_refused_and_the_topology_is_unchanged`;
- `a_wire_from_a_node_to_itself_is_a_cycle`;
- `an_event_wire_closes_a_cycle_with_wires`.

<a id="r16"></a>**R16.** The events of an event input port are ordered by `(offset, source)`, with sources in the order of [R12](nodes-wires.md#r12): events at
equal offsets come from the lower source first. The order is a merge of the sources' event outputs, each sorted ([R80](node-contract.md#r80)).

*Test*
- (`render`, `events.rs`): `events_of_two_wires_merge_by_offset_and_in_source_order_at_one_offset`;
- `events_of_three_wires_merge_with_an_empty_one_and_ties_keep_source_order`;
- `events_at_one_offset_from_two_ports_of_one_node_merge_in_the_order_of_the_ports_before_a_node_of_a_higher_key`;
- (`node`) `the_events_a_node_reads_are_the_sorted_ones_inside_the_block`.


<a id="r17"></a>**R17.** A node that reads non-scalar state shall own an `arc_lend::Reader`, built on the control side,
and lend it at most once per block inside `process`; it shall not keep the loan, keep an owning handle to published
state, or free it.

Scalars are the `Param<U>` cells the node owns. The graph lends nothing and reads no cell. Transport, play state, tempo,
loop and resync are such state: a node reads them at `io.output_frame()`.

A node shall build every reader in `Node::prepare` through `PrepareContext::reader` (`cx.reader(&publisher)`), which
names the reader's cell, and `Graph::reclaim` frees the cell's old values. `PublishedValueReader::new` and
`Setting::reader` of `tutti-graph-controls` build theirs that way. A bare `Publisher::reader` in a node names no cell;
the types do not refuse it. `docs/check-readers.sh` refuses the call in the crates of this repository that nodes are
written with; a crate of nodes elsewhere needs a check of its own.

*Test*
- (`node`): `a_node_that_reads_a_published_transport_at_its_frame_sees_the_frame_it_comes_out_at`;
- (`tutti-graph`): `reclaim_frees_a_value_retired_while_a_node_borrowed_it`;
- `the_cell_of_a_removed_node_is_reclaimed_once_its_instance_comes_back`;
- `reclaim_drops_the_readers_of_a_returned_instance_before_it_reclaims_the_cells`;
- `a_node_added_again_names_its_cell_once_and_a_dropped_cell_is_forgotten`;
- `a_node_refused_and_added_again_names_its_cell_once`;
- `a_node_that_panics_as_it_names_its_cells_is_refused_and_the_graph_is_unchanged`;
- (`tutti-graph-controls`): `a_published_value_names_its_cell`; `the_reader_of_a_setting_names_its_cell`.

That a loan cannot be kept is by construction (it borrows `io`).

<a id="r86"></a>**R86.** The graph shall have no input and no main output. Sound from outside enters through an inlet node the session
fills. An output is added by `add_output` and removed by `remove`; there may be any number, each with its own
`ChannelMap`, none distinguished. An output is reached by ordinary audio wires ([R11](nodes-wires.md#r11), [R12](nodes-wires.md#r12)); `add_output` returns its
input port.

*Test* (`spec`): `an_output_takes_wires_like_a_node_and_there_may_be_several`; `an_output_has_one_audio_input_and_no_other_port_and_takes_no_event_wire`.

<a id="r88"></a>**R88.** The fields of `Topology` shall be private and only its edits shall change it, so that every
`Topology` is valid by construction and no `Topology::check` exists. A deserializer replays the edits.

`connect` finds a cycle by a search from the new wire's target for its source, `O(V + E)`, over the wires ordered by
`(from, to)`; a refusal is at the call that caused it.

*Test* (`spec`): `a_topology_is_a_value_of_its_structure_not_of_the_order_of_its_edits`; `the_reverse_wire_stays_a_cycle_until_the_last_of_the_parallel_wires_is_gone`.
