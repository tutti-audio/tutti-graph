# 5.1 Edits

<a id="s5-1"></a>

This page lists the calls that change a graph, what each refuses, and when a change is heard. A `connect` that would close a
cycle, for example, fails at the call and changes nothing.

| Edit | Result | Refusals |
|---|---|---|
| `add(key, node)`, any `impl Node<F>` | `Result<Declaration, AddError<F>>` | `Prepare(PrepareError, node)`, `Edit(EditError, node)` |
| `add_output(key, ChannelMap)` | `Result<Port<AudioInput>, EditError>` | `DuplicateNode` |
| `remove(key)` | `#[must_use] Result<(), EditError>` | `UnknownNode` |
| `connect(wire)` | `Result<(), EditError>` | `UnknownNode`, `UnknownPort`, `ChannelMismatch`, `DuplicateWire`, `Cycle` |
| `connect_audio(from, to)`, `connect_events(from, to)` | `Result<Wire, EditError>` | `UnknownNode`, `NoMainPort`, then those of `connect` |
| `disconnect(wire)` | `Result<bool, EditError>` | `UnknownNode`, `UnknownPort` |
| `transaction(edit)` | `Result<T, E>` of `edit` | those of `edit` |

A refused call changes nothing. `add` refuses a key already taken before it prepares the node, then runs `prepare` under
a fuse, in which the node builds its readers, naming their cells ([R17](../requirements/nodes-wires.md#r17)), and then
`Topology::add_node`.

`connect_audio` and `connect_events` wire the main output of `from` to the main input of `to`
([the node interface](../model/node-interface.md)) and return the wire. An end is a key: a node's, or the one an output was added
under. An end with no such main port is refused with `NoMainPort`, which names the key and the kind of port.

*Test* (`tutti-graph`): `each_shortcut_wires_the_first_port_of_each_side`, `an_in_place_port_is_the_main_one`,
`a_control_input_is_passed_over`, `a_refused_shortcut_names_why_and_changes_nothing`.

`connect` raises `UnknownNode`, `UnknownPort`, `ChannelMismatch`, `DuplicateWire` and `Cycle` in that order; the first
that fails is the error. Sends and frees: `commit() -> Result<Generation, CommitError>` and `reclaim()` (D78, D77).

Reads: `topology()`, `node_metrics(key) -> Option<&NodeMetrics>`, `output_latency()` (the alignment of the plan last
committed, D78), `is_running(generation)` ([D78](commit.md#d78)), `config()`, `metrics()`, `memory()` and
`workers_without_priority()`.

<a id="r97"></a>**R97.** When `add` refuses a node, every variant of `AddError` shall carry the `Box<dyn Node<F>>` back, as the house rule
asks of an owned item a refused push returns. A node refused with `Edit` after a successful `prepare` comes back boxed, the same node that was passed; the processor `prepare` made is dropped on the control side.

*Test* (`tutti-graph`): `a_node_the_graph_refuses_comes_back_and_the_graph_is_unchanged`.

<a id="r48"></a>**R48.** A structural edit shall change the `Topology` at the call and take effect in the renderer at
the first block after the instance built from it is adopted.

A removal is immediate: the node and its wires leave the graph at the call, the next plan has no operation for them, and
the processor returns to the control side in the replaced instance.

The graph keeps no dying wire, no leaving node and no fade; the one thing of an old plan that runs after the new one has
arrived is the last block of [R150](#r150) and [R152](#r152).

*Test*
- (`spec`): `remove_drops_the_node_and_its_wires_and_reopens_what_they_blocked`;
- `removing_an_output_removes_its_wires`;
- (`tutti-graph`): `an_edit_keeps_node_state_and_delay_contents_across_the_swap`.

<a id="r55"></a>**R55.** A refusal at a call shall leave the `Topology` equal as a value, no instance in flight changed and the running graph's
output unchanged.

*Test* (`spec`): `a_cycle_is_refused_and_the_topology_is_unchanged`; (`tutti-graph`):
`a_refused_edit_leaves_the_graph_and_nothing_to_commit`.

<a id="r76"></a>**R76.** All edits made between two commits shall take effect together at one block boundary: every edit changes the `Topology`
only and sends nothing; a commit compiles the whole graph into one plan and sends one instance; the renderer adopts an
instance whole before any task of the block.

No block runs a partial set of the edits of one commit.

*Test* (`tutti-graph`): `the_audio_thread_renders_the_figure_across_commits_the_control_thread_makes_at_the_same_time`;
`an_edit_keeps_node_state_and_delay_contents_across_the_swap`.

<a id="r159"></a>**R159. Transaction.** `transaction(edit)` shall run `edit` on the graph. When `edit` returns `Ok`, its edits
stay and wait for a commit. When it returns `Err` or panics, the `Topology` shall be as it was when the call began,
with the edits made before the call still waiting, and nothing shall be sent to the renderer. A panic then goes on.

A node that was removed comes back with its processor, its background work and its `Readiness`, sent or not, and
`prepare` does not run again. The work of a node that a commit sent is asked once more. What `edit` added is dropped on
the calling thread, each drop with its panic caught.

A transaction inside another is kept or undone by itself; undoing the outer one undoes it too. `commit` inside a
transaction is refused with `InTransaction`, so nothing of an undone transaction is ever sent.

While a transaction is open, the graph keeps each removed node that was there when it began. Only what edits touch is
recorded, so nothing is copied when a transaction begins.

What `prepare` changed outside the graph, such as a notifier it wrote into a handle that two nodes share, is not undone.

*Test*
- (`tutti-graph`): `a_failed_transaction_in_a_new_graph_leaves_it_empty`;
- `a_failed_transaction_leaves_the_sound_and_what_the_nodes_hold_as_they_were`;
- `a_failed_transaction_keeps_the_edits_made_before_it`;
- `edits_made_over_an_untaken_commit_are_heard_after_a_failed_transaction`;
- `a_kept_transaction_waits_for_the_commit`;
- `a_transaction_inside_another_is_kept_or_undone_by_itself`;
- `a_commit_inside_a_transaction_is_refused`;
- `a_panic_in_a_transaction_undoes_its_edits`;
- `a_failed_transaction_undoes_a_key_removed_added_and_removed_again`;
- `events_on_their_way_arrive_after_a_removed_node_is_brought_back`;
- `a_failed_transaction_takes_back_a_wire_turned_round`;
- `a_failed_transaction_drops_what_it_added`;
- `a_node_removed_in_a_kept_transaction_is_dropped_when_it_ends`;
- `a_transaction_with_no_edit_changes_nothing`;
- `a_failed_transaction_once_the_renderer_is_dropped_puts_the_topology_back`;
- `random_transactions_leave_the_graph_the_model_says`;
- `a_failed_transaction_keeps_the_work_and_readiness_of_a_removed_node`;
- `a_failed_transaction_brings_back_work_that_no_commit_has_sent`;
- `the_commit_drops_the_work_that_was_removed_before_a_failed_transaction`;
- `the_commit_drops_the_work_removed_in_a_kept_transaction`;
- `a_failed_transaction_asks_the_work_of_a_restored_node_again`;
- `a_removed_node_keeps_its_readiness_until_the_transaction_ends`;
- `a_panic_as_a_node_is_dropped_by_a_transaction_is_caught`;
- `a_panic_as_a_readiness_drops_with_the_graph_is_caught`.

<a id="r150"></a>**R150. A removed node's last block.** A node may ask in its Declaration for a final call,
`set_final_call(releases)`.

When the renderer is sent a plan that no longer has such a node, it shall first render one block of the plan that has
it, in which that node gets `Processor::end` in place of `process` and every other node gets `process`; it shall adopt
the new plan after that block and render it from the next.

`end` shall be called once, for a node of the running plan that asked and that the new plan does not call, by node
identity: a node added again under the same key is another node, unless both declare one `Continuity`
([R157](beyond-a-commit.md#r157)).

It is called although the node reported idle, `wakes` is not asked and a report of idle in it is ignored; it is not
called for a node that panicked, for a node the renderer never ran, or when the renderer or the graph is dropped.

The block reads the old plan's wires, so those the same commit removes still carry what `end` writes, and an event on a
wire delayed for latency leaves the delay as an event of a removed source does
([R139](../requirements/event-rates.md#r139)).

`releases` is the most events `end` may push into each event port on top of the port's rate.

The port's rate in the plan is that rate plus `releases`, so every value, line and downstream rate has the room
([R138](../requirements/event-rates.md#r138)); a push of `process` is still refused past the rate without them.

A node downstream whose own rate is fixed may refuse some of what it is passed, and counts it.

Events are what the call guarantees. The block has from one frame to `μ` frames, the last one the caller happens to
render, and only the frames of a delayed wire that leave the delay in it are heard, so no fade of audio is promised.
The default `end` writes silence and gives no event.

A commit that removes a node with a final call takes effect one block later than another: the block that receives it
renders the old plan, `is_running` answers for it once the new plan has rendered a block, and the next plan is received
only after that.

*Test*
- (`tutti-graph`): `a_removed_node_releases_its_note_in_the_last_block_of_the_plan_that_has_it`;
- `a_release_crosses_a_compensated_event_wire_that_outlives_its_source`;
- `a_release_uses_the_wires_the_same_commit_disconnects`;
- `a_node_replaced_under_its_key_is_ended_and_its_successor_is_not`;
- `a_node_that_used_its_whole_rate_releases_and_none_is_lost`;
- `a_rate_counts_the_events_of_a_final_block`;
- `a_node_added_with_a_removal_that_has_a_final_call_is_first_heard_a_block_later`;
- `an_idle_node_is_still_ended`;
- `a_plan_sent_right_after_a_final_block_waits_for_the_one_before_to_render`;
- `a_final_block_is_the_same_on_one_thread_and_on_four`;
- `a_panic_in_the_final_call_silences_the_node_and_the_next_plan_renders`;
- (`plan`): `a_draft_sized_without_release_room_is_refused`;
- (`node`): `the_default_final_call_writes_silence_and_leaves_no_event`.

<a id="r152"></a>**R152. A removed event wire's release.** When the plan a renderer is sent no longer has an event wire out of an event output, and keeps the wire's source node,
which asked for a final call ([R150](#r150)), the renderer shall first render one block of the plan that has the wire,
in which the node gets `process` as in any block, although it reported idle, and then `Processor::release(port,
events)`, once for each such port; it shall adopt the new plan after that block.

What the call writes into `events` shall reach each removed wire of the port and no other wire. A node removed in the
same commit is ended and not asked to release; a wire that stays with another delay for latency is not removed.

On a removed wire the events arrive after the source's events of that block, at one offset after the sink's own, and
through the wire's delay: what leaves the delay after the block is queued, and every later plan delivers it while the
wire drains, so it arrives after the events already on the line.

A sink that reported idle is called for them. `events` takes the node's `releases` over all the call writes, is apart
from the room of the port, and counts what it refuses in `NodeMetrics::refused_events`. A wire out of an in-place event
port is not released.

The release is for one wire, as MIDI requires of the sender of a note:

- "The transmitter, however, must send a corresponding Note Off message for every Note On sent." (MIDI 1.0 Detailed
  Specification 4.2.1, Additional Explanations and Application Notes, "Assignment of Note On/Off Commands"). MIDI 2.0
  takes it over: "For fundamental functions of Note Off see the MIDI 1.0 Specification" (M2-104-UM 1.1.2, sections 7.3.1
  and 7.4.1).
- All Notes Off is no substitute: it "will turn off all voices controlled by the assigned Basic Channel", and "In no case
  should they be used in lieu of Note-Off commands to turn off notes which have been previously turned on" (MIDI 1.0
  Detailed Specification 4.2.1, "Mode Messages as All Notes Off Messages").
- Active Sensing is the receiver's recovery from a lost link, not a sender's way to end a note: "If no messages are
  received within this time period the receiver will assume the MIDI cable has been disconnected for some reason and
  should turn off all voices and return to normal operation" (MIDI 1.0 Detailed Specification 4.2.1, "Active Sensing").

*Test*
- (`tutti-graph`): `a_disconnected_wire_gets_the_release_after_the_blocks_own_events`;
- `a_wire_the_port_keeps_gets_no_release`;
- `another_source_into_the_same_input_keeps_its_notes`;
- `a_node_removed_with_its_wire_is_ended_once_and_not_asked_to_release`;
- `a_release_past_its_room_is_refused_and_counted`;
- `an_idle_node_still_releases_and_an_idle_sink_still_hears_it`;
- `a_release_reaches_an_in_place_event_port`;
- `a_release_over_a_delay_shorter_than_the_block_arrives_after_the_delayed_notes`;
- `a_release_over_a_delay_longer_than_the_block_arrives_after_the_delayed_notes`;
- `a_release_still_on_its_way_outlives_a_later_commit`;
- `a_node_that_asks_for_no_final_call_is_not_asked_to_release`;
- `a_panic_in_a_release_silences_the_node_and_the_next_plan_renders`;
- `a_release_is_the_same_on_one_thread_and_on_four`.
