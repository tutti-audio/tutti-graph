# 5.4 Work, notices and replacement

What a node needs besides its calls in a block: work away from the audio thread, to know which plan plays, and to
outlive an edit that replaces it.

## Background work

<a id="d81"></a>**D81 A node hands its work over.** `Node::take_work() -> Option<Box<dyn BackgroundWork>>` and
`Node::readiness() -> Option<Box<dyn Readiness>>` are asked once, when `Graph::add` has accepted the node.
`BackgroundWork` is `due(&mut WorkContext) -> Due` and `step(&mut WorkContext) -> Result<(), WorkError>`, and `Due` is
`Now { time_left }`, `After { wait, time_left }` or `Done`. `Graph::is_ready()` asks every `Readiness` of a node whose work is not gone, and a node may have a `Readiness` and no
work.
`PrepareContext::into_notifier` gives the graph what `prepare` asked for, and `PrepareContext::scope` hands a node
prepared inside another the same notifier.

<a id="d82"></a>**D82 The `WorkQueue` serves it.** `GraphBuilder::build` returns a `WorkQueue` beside the graph, and
`WorkQueue::new` makes one with no graph. The app serves it: `run(report)` on each of its threads, or
`run_for(budget, report)` from a loop. The library starts no thread. `WorkQueue::add(work)` takes work of no node and
returns a `WorkHandle`, which has its notifier and can cancel it.

<a id="r153"></a>**R153. When work runs.** The queue shall get the work of a node at the commit that sends the node,
and, once the renderer has taken a commit without the node, a thread that serves it shall drop the work with no further
call of the app. So it shall once a commit that returns `Disconnected` has left the node out. `close`, or for the queue
of a graph dropping the graph, drops all of it and ends every `run`. Dropping the last `WorkQueue` drops all of it. A
node that panics in `take_work` or `readiness` shall be refused.

*Test* (`tutti-graph`): `work_arrives_at_the_commit_that_sends_its_node`;
`the_work_of_a_removed_node_goes_once_the_renderer_runs_without_it`;
`run_ends_when_the_graph_is_dropped_or_the_queue_closed`; `the_last_clone_takes_the_work_with_it`;
`a_refused_add_takes_no_work`; `work_that_is_done_is_dropped`;
`run_drops_the_work_of_a_removed_node_with_no_further_call`; `a_node_that_panics_as_it_is_taken_apart_is_refused`;
`a_panic_as_a_removed_node_is_dropped_leaves_the_removal_to_be_sent`;
`a_work_added_by_hand_can_be_notified_and_cancelled`;
`a_dropped_renderer_lets_the_work_of_removed_nodes_go`;
`a_commit_that_finds_the_renderer_gone_wakes_an_idle_thread`;
`a_queue_with_no_graph_serves_added_work_until_closed`;
`the_last_clone_of_a_queue_with_no_graph_takes_the_work_with_it`.

<a id="r154"></a>**R154. A notifier for each work.** `WorkContext::notifier` shall be of that work alone: a
notification has the queue ask that work and no other. A notification made within 10 ms after the work's last step
waits until then; one made later, or a first one, is acted on at once. A step that failed shall be followed by nothing
of that work for 10 ms. Of the steps due at once, the one that runs out first is taken first, of equals the one served
longest ago; a step whose `After` wait has passed shall rank as running out no later than 100 ms after it. `PrepareContext::notifier` shall be the same notifier, so that a node's processor has it from
its first block.

*Test* (`tutti-graph`): `the_notifier_from_prepare_asks_the_work_of_its_node`;
`a_notification_asks_its_own_work_and_no_other`;
`a_notification_right_after_a_step_waits_ten_milliseconds`; `the_step_that_runs_out_first_is_taken_first`;
`a_node_that_notifies_in_every_block_is_stepped`; `a_failed_step_is_followed_by_nothing_for_ten_milliseconds`;
`of_two_steps_that_run_out_together_the_one_served_longer_ago_is_first`;
`a_step_whose_time_has_passed_is_not_kept_waiting_by_one_that_is_always_due`; `only_a_step_waiting_for_its_time_ages`.

The `wait` of `After` counts from the first answer since the last step. A later answer may bring the step forward
and never pushes it back.

*Test* (`tutti-graph`): `a_work_that_moves_its_time_on_is_stepped_again_at_the_later_one`.

<a id="r155"></a>**R155. Threads that serve.** A thread in `run` shall see the notifications made so far before each
step it takes, so that a thread that is never idle still hears of them. While one thread does a step, a notification
shall be seen by another that waits. `run_for` shall not wait, and shall take no further step once its budget has
passed. A thread in `run` beside it shall be told of what it leaves to be done.

*Test* (`tutti-graph`): `a_long_step_on_one_thread_leaves_the_others_their_notifications`;
`run_for_stops_at_its_budget_and_says_how_long_nothing_is_due`; `run_beside_run_for_loses_no_notification`;
`a_thread_in_run_hears_of_what_run_for_leaves`; `a_thread_that_is_never_idle_still_hears_of_notifications`;
`a_slow_drop_on_one_thread_leaves_the_others_their_notifications`;
`cancel_wakes_an_idle_thread_which_drops_the_work`.

<a id="r156"></a>**R156. Errors and panics.** An error of a step shall be reported with the key of its node, unless
R160 says it is removed. A work that panics is reported and dropped, and the others go on. `due`, `step`, the drop of a
work and the report of an error may call the queue. A node whose work is gone counts as ready.

*Test* (`tutti-graph`): `errors_come_with_the_key_and_a_panic_ends_only_its_own_work`;
`a_drop_and_a_report_that_call_back_do_not_deadlock`; `due_may_call_the_queue`;
`a_node_whose_work_is_gone_is_ready`; `a_graph_is_ready_when_every_node_is`;
`no_step_of_a_work_starts_once_it_is_cancelled`.

<a id="r160"></a>**R160. Errors outside the work.** `PrepareContext::error_reporter` gives a node an `ErrorReporter`,
for an error it meets outside its work, such as a clip that reads in its processor in a graph that renders offline.
`report` locks and may allocate, so it is not for the audio thread of a graph that plays live. A thread that serves the
queue shall be woken by it, and shall give each error to the callback of `run` or `run_for` with the key of the node,
each node's in the order reported. Once a node is removed for good, at `remove` outside a transaction and when the
outermost one is kept inside, nothing of it shall be given: neither an error or a panic of its work nor what waits of
its reporter. An undone removal reports as before, and a call of the callback that runs already is not taken back. The
errors of a node that `add` refused or that an undone transaction added shall not be given, and those of a node added
in a transaction only once it is kept. While 8 of a node wait, its later ones are dropped. A thread in `run` shall give
what was reported before the queue closed before it returns. The drop of a `WorkError` shall catch a panic of the drop
of the error inside.

*Test* (`tutti-graph`): `what_a_processor_reports_comes_in_order_with_the_key_of_its_node`;
`a_report_wakes_a_thread_in_run`; `nothing_of_a_removed_node_is_reported`; `an_undone_removal_reports_as_before`;
`what_a_work_fails_with_after_its_node_is_removed_is_not_reported`;
`a_node_of_an_undone_transaction_reports_nothing`; `a_node_of_a_kept_transaction_reports_once_it_is_kept`;
`only_the_first_eight_errors_of_a_node_wait`; `an_error_whose_drop_panics_is_dropped_all_the_same`;
`what_is_reported_before_the_queue_closes_is_given_by_run`;
`errors_from_many_threads_come_in_order_and_none_is_left_waiting`.

*Test* (`tutti-graph-node`): `a_scope_reports_to_the_reporter_of_its_node`.

<a id="r161"></a>**R161. Who failed.** The callback of `run` and `run_for` shall get each failure as a `WorkFailure`: the key, the
error, and `is_node_removed`. A callback may wait for the app's lock while the node is replaced under its key, after the
queue has looked, so it asks again under the lock under which the app removes nodes. It shall say `true` only once the
node is removed for good: never for a removal that a transaction can still undo or has undone. A `due` that panics while
the queue closes shall be reported like any other.

*Test* (`tutti-graph`): `a_callback_that_waits_for_a_lock_is_told_that_its_node_is_removed`;
`a_failure_says_removed_only_once_no_transaction_can_undo_that`;
`an_answer_that_panics_as_the_queue_closes_is_reported`.

<a id="r169"></a>**R169. Who waits for readiness is told.** A notification of the notifier that `prepare` handed out shall reach every
change notifier once a thread serves the queue, of a node with a `Readiness` and no work too, also one made before any
thread served. It shall neither lock nor allocate. The notifier of such a node shall be open for as long as the graph
keeps the node and the queue is open, through a transaction that could bring the node back, and closed once either
ends. A node with neither work nor `Readiness` shall have a closed one. Such a node is asked whether it is ready also
once the queue is closed.

*Test* (`tutti-graph`): `a_waiter_hears_of_a_node_without_work`;
`a_notification_before_the_queue_is_served_is_not_lost`;
`a_node_without_work_is_heard_for_as_long_as_the_graph_keeps_it`;
`a_node_that_notifies_without_pause_is_still_heard_afterwards`;
`a_node_without_work_is_asked_whatever_becomes_of_the_queue`.

## Which plan plays

<a id="d83"></a>**D83 The running plan.** `Graph::running() -> Running { generation, since }` is the ticket of the
instance the renderer plays and the first frame it rendered with it. `Graph::add_change_notifier(Notifier)` adds one
who is told of each commit the renderer takes, after both are published, and of each time what `is_ready` answers may
have changed. A closed notifier is forgotten.

*Test* (`tutti-graph`): `since_is_the_first_frame_the_commit_played`;
`the_commit_notifier_is_notified_once_for_each_commit_taken`; `a_change_is_told_to_every_listener`.

## Replacing a node

<a id="r157"></a>**R157. A node carried on.** Nodes that declare one `Continuity` are one node under one key: a node
that replaces another of them keeps what its wires hold and counts what was sent against the same rate, and the old
one gets no final call. A wire the same commit removes is released by the old node if it asked for a final call
([R152](edits.md#r152)). Under another key the old one is removed as any other.

*Test* (`tutti-graph`): `a_node_carried_on_gets_no_final_call`; `a_wire_removed_from_a_carried_on_node_is_released`;
`a_wire_removed_as_its_source_is_carried_on_is_released_once`; `removing_the_newer_of_two_tells_the_older_one_again`;
`the_old_node_releases_a_wire_that_goes_as_it_is_carried_on`;
`a_node_carried_on_counts_what_was_sent_before_against_the_same_rate`.

<a id="r158"></a>**R158. Adoption.** A node that declared `set_adoption_call` gets `Processor::adopted(generation)` once
for each plan that has it, before any node of the plan is processed.

*Test* (`tutti-graph`): `each_plan_is_told_to_the_nodes_that_ask_before_they_run`.
