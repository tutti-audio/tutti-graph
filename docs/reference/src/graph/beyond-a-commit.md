# 5.4 Work, notices and replacement

What a node needs besides its calls in a block: work away from the audio thread, to know which plan plays, and to
outlive an edit that replaces it.

## Background work

<a id="d81"></a>**D81 A node hands its work over.** `Node::take_work() -> Option<Box<dyn BackgroundWork>>` and
`Node::readiness() -> Option<Box<dyn Readiness>>` are asked once, when `Graph::add` has accepted the node.
`BackgroundWork` is `due(&mut WorkContext) -> Due` and `step(&mut WorkContext) -> Result<(), WorkError>`, and `Due` is
`Now { runs_out }`, `After { wait, runs_out }` or `Done`. `Graph::is_prepared(locates)` asks every `Readiness`.

<a id="d82"></a>**D82 The `WorkQueue` serves it.** `GraphBuilder::build` returns a `WorkQueue` beside the graph. The
app serves it: `run(report)` on each of its threads, or `run_for(budget, report)` from a loop. The library starts no
thread. `WorkQueue::add(work)` takes work of no node and returns its notifier.

<a id="r153"></a>**R153. When work runs.** The queue shall get the work of a node at the commit that sends the node,
and shall drop it once a commit without the node is running, outside any call of the graph. Dropping the graph,
`close` or dropping the last `WorkQueue` drops all of it and ends every `run`.

*Test* (`tutti-graph`): `work_arrives_at_the_commit_that_sends_its_node`;
`the_work_of_a_removed_node_goes_once_the_renderer_runs_without_it`;
`run_ends_when_the_graph_is_dropped_or_the_queue_closed`; `the_last_clone_takes_the_work_with_it`;
`a_refused_add_takes_no_work`; `work_that_is_done_is_dropped`.

<a id="r154"></a>**R154. A notifier for each work.** `WorkContext::notifier` shall be of that work alone: a
notification has the queue ask that work and no other. A notification made within 10 ms after the work's last step
waits until then; one made later, or a first one, is acted on at once. Of the steps due at once, the one that runs out
first is taken first. `PrepareContext::notifier` shall be the same notifier, so that a node's processor has it from
its first block.

*Test* (`tutti-graph`): `the_notifier_from_prepare_asks_the_work_of_its_node`;
`a_notification_asks_its_own_work_and_no_other`;
`a_notification_right_after_a_step_waits_ten_milliseconds`; `the_step_that_runs_out_first_is_taken_first`;
`a_node_that_notifies_in_every_block_is_stepped`.

The `wait` of `After` counts from the first answer since the last step. A later answer may bring the step forward
and never pushes it back.

*Test* (`tutti-graph`): `a_work_that_moves_its_time_on_is_stepped_again_at_the_later_one`.

<a id="r155"></a>**R155. Threads that wait.** While one thread does a step, a notification shall be seen by another
that waits. `run_for` shall not wait, and shall take no further step once its budget has passed.

*Test* (`tutti-graph`): `a_long_step_on_one_thread_leaves_the_others_their_notifications`;
`run_for_stops_at_its_budget_and_says_how_long_nothing_is_due`.

<a id="r156"></a>**R156. Errors and panics.** An error of a step shall be reported with the key of its node. A work that
panics is reported and dropped, and the others go on. The drop of a work and the report of an error may call the queue.

*Test* (`tutti-graph`): `errors_come_with_the_key_and_a_panic_ends_only_its_own_work`;
`a_drop_and_a_report_that_call_back_do_not_deadlock`.

## Which plan plays

<a id="d83"></a>**D83 The running plan.** `Graph::running() -> Applied { generation, since }` is the ticket of the
instance the renderer plays and the first frame it rendered with it. `Graph::set_commit_notifier(Notifier)` has the
renderer notify once for each commit it takes, after both are published.

*Test* (`tutti-graph`): `since_is_the_first_frame_the_commit_played`;
`the_commit_notifier_is_notified_once_for_each_commit_taken`.

## Replacing a node

<a id="r157"></a>**R157. A node carried on.** Nodes that declare one `Continuity` are one node under one key: a node
that replaces another of them keeps what its wires hold, the old one gets no final call, and a wire the same commit
removes is released ([R152](edits.md#r152)). Under another key the old one is removed as any other.

*Test* (`tutti-graph`): `a_node_carried_on_gets_no_final_call`; `a_wire_removed_from_a_carried_on_node_is_released`;
`a_wire_removed_as_its_source_is_carried_on_is_released_once`; `removing_the_newer_of_two_tells_the_older_one_again`.

<a id="r158"></a>**R158. Adoption.** A node that declared `set_adoption_call` gets `Processor::adopted(generation)` once
for each plan that has it, before any node of the plan is processed.

*Test* (`tutti-graph`): `each_plan_is_told_to_the_nodes_that_ask_before_they_run`.

<a id="r159"></a>**R159. A removed node that fades.** When the plan a renderer takes no longer has a node that declared
`set_fade_out(length)`, it shall play the old plan on for the longest such length plus the old plan's alignment, with
each such node's audio outputs scaled by a ramp that reaches silence `length` frames after the first of those blocks.
It shall then take the new plan as it would have at once ([R150](edits.md#r150)). Events are not faded. Until then
`running` answers with the old plan and nothing further is received.

The renderer holds the old instance until it takes another one, so a node removed with a fade is freed one commit later.

*Test* (`tutti-graph`): `a_removed_node_fades_out_and_the_commit_is_taken_after_it`;
`a_node_replaced_under_its_key_fades_before_the_new_one_is_heard`;
`a_node_carried_on_and_a_node_without_a_fade_are_not_faded`; `the_end_of_the_ramp_comes_out_of_the_delay_lines`;
`one_more_commit_is_taken_while_nodes_fade`; `a_renderer_dropped_while_nodes_fade_gives_everything_back`.
