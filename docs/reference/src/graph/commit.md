# 5.3 Commit, swap and reuse

<a id="s5-3"></a>

This page follows a `commit` from your thread to the audio thread and back. After
`let ticket = graph.commit()?.generation`, `graph.is_running(ticket)` is `false` until the renderer has started a block
with the new plan.

`commit()` is `prepare_commit()` and then `send` ([R164](commit.md#r164)), and does both again if the send is
overtaken. The two do these, in this order:

1. refuse `InTransaction` inside a `transaction` ([R159](edits.md#r159)), and else return the last ticket if no edit waits;
2. take back and free each instance the renderer gave back;
3. fix the adoption frame of each draining wire whose replacing plan is adopted ([D80](../model/editing.md#d80));
4. if the last instance sent still waits for the renderer, go back to the wires and lines from before that send
   ([R162](commit.md#r162));
5. compare the event wires of the plan it starts from with the topology's, keep the first plan (`GenerationRange::start`)
   of each unchanged wire, make the others draining wires, and drop the draining wires whose sink is gone or whose end
   has come;
6. compile with these lifetimes and with the weights of the nodes' last call times (which verifies);
7. build the instance;
8. put it in the place of the one that waits, or else send it;
9. keep the new plan's wires and their rates.

Steps 2 to 7 are `prepare_commit`, which also frees what the send before put aside; 8 and 9 are `send`.

A compile or build that fails changes none of it, and an instance that waited stays sent.

`reclaim()` takes back and frees the returned instances, fixes the ends of draining wires, reclaims the cells the nodes
named ([R17](../requirements/nodes-wires.md#r17)), frees the lines `LineStorage::reclaim` can free and then the arenas
nothing points into, in that order: a returned instance drops the readers of the processors it alone ran, before their
cells are reclaimed.

<a id="r96"></a>**R96.** The `Graph` shall have no `tick`: nothing runs on its own, and each call has one job. `commit` sends edits and frees only the
what the renderer and earlier sends let go of; `reclaim` frees and sends nothing; the log drains apart
([D79](../renderer/panics-logs.md#d79)). An app in a frame loop calls `commit` and `reclaim` once a frame.

*Test*
- (`tutti-graph`): `a_commit_with_no_edit_sends_nothing_and_returns_the_last_ticket`;
- `a_commit_while_the_last_is_not_adopted_replaces_it`;
- `reclaim_frees_what_the_renderer_let_go_of_and_nothing_before_it_is_let_go`;
- `a_disconnect_of_a_wire_that_is_not_there_leaves_nothing_to_commit`.

<a id="r27"></a>**R27.** At most one instance shall wait for the renderer. Every commit is compiled against the plan the renderer
runs or is taking; a commit made while an instance waits takes its place ([R162](commit.md#r162)).

*Test* (`tutti-graph`): `commits_that_replace_an_untaken_one_sound_as_one_commit_of_all_the_edits`;
`state_and_events_carry_on_while_commits_replace_each_other`.

<a id="r162"></a>**R162. Replacing a commit.** A commit made while the last instance sent still waits shall be built as if that
instance had never been sent, and shall take its place with no moment at which the renderer finds neither.

The wires and delay lines from before the replaced send are kept until the renderer takes the instance, and the new plan
is compiled from them. The replaced instance is freed on the control side; no node of it is ever called, and
`Commit::replaced` names its ticket, which `is_running` reports as running once a later plan runs. If the renderer begins
to take the instance while its replacement is built, nothing is replaced: the replacement is built again, against it, and
sent after it. A compile or build that fails leaves the waiting instance to be taken. Both instances are in memory while
one is built to replace the other, so near the memory limit a replacing commit can fail where one commit of all the
edits would fit, until the renderer takes the waiting one. The work of a node that only instances never taken held ends
when a commit without the node replaces them; any other removed node's work ends when the renderer takes the commit.

*Test* (`tutti-graph`): `commits_that_replace_an_untaken_one_sound_as_one_commit_of_all_the_edits`;
`a_commit_names_the_one_it_replaced`; `a_commit_that_fails_leaves_the_untaken_one_to_be_taken`;
`a_commit_after_one_that_failed_replaces_the_untaken_one`;
`a_commit_that_fails_leaves_the_delay_lines_of_the_untaken_one`;
`a_commit_that_fails_leaves_the_wires_of_the_untaken_one`;
`a_commit_that_the_renderer_overtakes_follows_the_one_it_took`;
`the_work_of_a_node_removed_by_a_replaced_commit_goes_once_the_replacing_one_runs`;
`the_work_of_a_node_removed_by_a_replacing_commit_goes_once_it_runs`;
`the_work_of_a_node_the_renderer_never_had_goes_with_the_replacing_commit`;
`the_work_of_a_node_that_both_commits_had_goes_once_a_later_one_runs`;
`the_work_of_a_node_outlives_a_commit_that_the_renderer_overtakes`;
`a_panic_in_the_drop_of_a_replaced_processor_leaves_the_graph_in_step`.

<a id="r164"></a>**R164. A commit in two parts.** So that a caller can hold a lock of its own while the graph is handed over and
not while it is built, `Graph::prepare_commit` shall do all of a commit but the hand-over, and `PreparedCommit::send`
the hand-over alone.

`send` runs no code of the app, drops no processor and never waits for the renderer to render. Its time does not grow
with the graph, only with the number of nodes with background work that were added or removed. What it displaces (the
replaced instance, the instances the renderer gave back, the wires and lines it no longer goes back to) is kept until the
next `prepare_commit` or `reclaim` frees it, as is the work of a new node that a closed `WorkQueue` refuses. If it was built to replace an instance that the renderer has taken since, it
sends nothing and returns `SendError::Overtaken`; the next one follows the taken instance, so it is not overtaken. With
the renderer gone it returns `SendError::Disconnected`.

A `PreparedCommit` borrows the graph, so no edit comes between the two parts. Dropped unsent, it leaves the waiting
instance, the wires and the delay lines as they were, and its edits, removed works and removed nodes go out with the
next commit, as after an error of `commit`.

*Test* (`tutti-graph`): `a_send_keeps_the_processors_of_the_commit_it_replaces`;
`a_send_that_is_overtaken_keeps_what_the_renderer_gave_back`; `a_send_to_a_dropped_renderer_keeps_what_it_gave_back`;
`a_send_allocates_as_little_for_a_large_graph_as_for_a_small_one`; `a_built_commit_is_heard_once_it_is_sent`;
`a_built_commit_that_is_dropped_unsent_leaves_the_graph_as_it_was`;
`the_work_of_a_commit_dropped_unsent_waits_for_the_next_commit`;
`a_send_keeps_the_work_that_a_closed_queue_refuses`; `a_replacing_send_says_that_the_renderer_is_dropped`.

<a id="r163"></a>**R163. When a commit starts.** The first block of a commit shall begin at most three of the largest blocks
(`MAX_BLOCKS_BEFORE_COMMIT_STARTS`) after `Metrics::frames_rendered` as read when `commit` returns. A last block of the
graph before, for final calls or released wires, is one of the three each time: the one this commit needs, counting what
the commits it replaced removed, and the one the renderer is rendering when `commit` returns. With one of them the bound
is two; with neither it is one.

*Test* (`tutti-graph`): `a_commit_begins_at_most_three_blocks_after_it_returns`;
`what_is_published_three_blocks_on_is_read_by_no_older_graph`.

<a id="r165"></a>**R165. A transport and its latency.** `TransportPublisher` (`tutti-graph-transport`) shall publish every
transport its `Machine` returns, from a command, a cancel and `advance`, and shall let no command take effect, or be
cancelled, before the frame the caller can still reach plus the latency it was given.

*Test* (`tutti-graph-transport`): `a_command_reaches_a_synced_node_without_another_call`;
`latency_moves_the_first_frame_a_command_can_reach`; `a_queued_command_is_ended_and_published_by_advance`;
`what_a_node_reads_follows_each_change_the_machine_returns`;
`a_cancelled_change_is_taken_from_what_a_node_reads`.

With a graph (`TransportPublisher::with_graph`), that latency shall be the longest of the graphs that may run, as told by
the tickets of the commits and the one the renderer publishes: a longer one counts from its commit, and a lower one once
its graph runs or nothing longer can.

*Test* (`tutti-graph-transport`): `a_shorter_latency_counts_once_the_renderer_runs_its_graph`;
`a_commit_while_a_graph_is_being_taken_counts_each_graph_that_may_run`;
`no_node_misses_a_start_or_sees_a_computed_frame_change`;
`a_kept_node_is_asked_again_for_the_frames_it_computed_ahead_of_a_lower_latency`.

<a id="r93"></a>**R93.** The swap is `tutti_rt_slot`: `SlotSender::send` on the control side and `SlotReceiver::receive`
on the audio side, which makes the sent instance current and gives the old one back. Adoption moves nothing
([D73](../model/delay-lines.md#d73)), so the slot's `keep` hook is empty.

The slot holds at most one pending instance, which `replace_pending` changes for another and returns. It returns the
instance adoption replaced through `take_back`. Neither end allocates, frees or waits on the audio thread; `send` is
refused while an instance waits or while a return has not been taken (one may wait while the renderer is taking the last),
and a refused instance comes back whole.

*Test* (`tutti-graph`): `the_audio_thread_renders_the_figure_across_commits_the_control_thread_makes_at_the_same_time` (40 swaps across threads).

<a id="r117"></a>**R117. Send protocol.** To send, the `Graph` shall first try `replace_pending` if the last instance may still
wait; else drain `take_back`, then `send`, and do both again while `send` is refused and the renderer is there. A
refused `send` is followed by `replace_pending`, which fails unless an instance waits where none may: then it takes that
place, so that the loop ends, and a debug build panics.

The audio side pushes the instance it replaced before it ends its take, so every return it will make for an instance is
in the queue once `is_pending` is seen false, and the drain empties it.

An instance the slot refuses because the renderer is gone is freed on the control side and the commit returns
`CommitError::Disconnected`. (`tutti-rt-slot` documents this order with an example; that is outside this repository.)

*Test* (`tutti-graph`): `a_commit_frees_the_instances_the_renderer_gave_back_before_it_builds_the_next`; `commits_racing_renders_leave_one_instance_in_memory_and_each_is_adopted`.


<a id="r143"></a>**R143. Handles.** Everything that outlives an instance shall be a handle the `Graph` owns: node
states, the stores of the arenas, the silence buffer, audio rings and event lists ([D73](../model/delay-lines.md#d73)).

`Instance::new` shall build an instance that holds the handles it keeps, so adoption exchanges one pointer and moves no
state, and no instance names or depends on the one it replaces. A larger event list takes the events of the old one at
its first feed.

The audio thread shall never drop a handle: the `Graph` keeps a clone of each handle it replaced and drops it once only
it has it (`LineStorage::reclaim`).

*Test*
- (`tutti-graph`): `an_edit_keeps_node_state_and_delay_contents_across_the_swap`;
- `the_audio_thread_renders_the_figure_across_commits_the_control_thread_makes_at_the_same_time`;
- (`render`): `the_events_in_flight_when_a_line_gets_a_larger_list_come_out_at_the_new_length`;
- `the_control_side_frees_the_old_ring_only_once_the_audio_side_has_let_it_go`.

<a id="r94"></a>**R94.** Adoption shall carry state by key and by line source, because the new instance holds the
handles of the old ([R143](commit.md#r143)): a node the new plan keeps has the same `NodeHandle`, and a line has the
same ring or list while its length fits ([R107](../renderer/delay-lines.md#r107)).

A node removed and added again under the same key is a new node with a new processor. Processors are created once, by
`prepare`, and are never moved on the audio thread.

The adoption comes before the new plan's first block; where the old plan has a last block for a final call
([R150](edits.md#r150)), it comes after that block.

*Test* (`tutti-graph`): `an_edit_keeps_node_state_and_delay_contents_across_the_swap`;
`a_delay_line_of_a_new_length_keeps_every_frame_and_a_new_node_starts_new`.

<a id="r95"></a>**R95.** Every commit shall rank the tasks by the nodes' measured weights, each node's last call time (a node never called is
unmeasured). The ranks change no output bit. A graph that is not edited keeps the order of its last commit.

*Test*
- (`tutti-graph`): `a_commit_ordered_by_measured_times_renders_the_same_bits`;
- (`plan`) `a_weight_changes_the_priorities_and_no_task_edge_or_offset`;
- (`pool`) `a_thread_continues_with_the_ready_successor_of_highest_priority_and_queues_the_rest`.

Not testable end to end: the weights are wall-clock readings.


<a id="r118"></a>**R118. Reuse across commits.** An edit shall allocate only what the handles cannot give.

`Instance::new` takes the audio store, the event store and the silence buffer unless the plan outgrows them, and a
line's ring or list unless the line outgrows it ([R107](../renderer/delay-lines.md#r107)); what it cannot take is
allocated on the control side.

The buffers it takes hold the old plan's values. A node writes every frame of its outputs, and the renderer has filled
them before the call, so none of those values is heard ([R79](../requirements/node-contract.md#r79), [R116](../renderer/nan-fill.md#r116)).

*Test* (`tutti-graph`): `an_edit_takes_only_what_the_old_instance_cannot_give` (one new line, the one the added chain
needs); `an_edit_that_raises_the_alignment_gives_every_line_a_new_ring`. 

<a id="d78"></a>**D78 Committed and adopted.** `Graph::commit() -> Result<Commit, CommitError>` returns the ticket of the
plan it sent, and the ticket of the plan it replaced, if it replaced one ([R162](commit.md#r162)). `Graph::output_latency()` reads the alignment `A` of the plan last committed, at once.

`Graph::is_running(Generation) -> bool` reads whether the renderer has adopted that plan: the renderer publishes the
generation of the instance it adopts, after the adoption and in the block that first renders it ([R150](edits.md#r150)),
and the `Graph` compares with `Generation::has_reached`.

Nothing waits: a caller that needs the latency it hears polls `is_running`. The ticket is `tutti-rt-seqlock`'s
`Generation`, the house type for an applied value.

A commit has one job, to send the edits: with no edit since the last it sends nothing and returns the last ticket. It is
never refused because the last one is not adopted. It builds the whole graph again, so its time grows with the graph,
faster than linearly.

It takes back the instances the renderer replaced, because the slot admits no send before they are, and frees them.
It can be made in two parts, to build apart from handing over ([R164](commit.md#r164)).

The other control-side work has its own call, which sends nothing and waits for nothing: `reclaim()` frees what the
renderer let go of (taken-back instances, lines nothing reads, old values of the cells the nodes read, arenas nothing
points into).

An app in a frame loop calls `commit` and `reclaim` at the end of the frame, and drains the log apart
([D79](../renderer/panics-logs.md#d79)). `Graph<F>` is `Send` and `Sync`, so it can be a resource an ECS world holds.
