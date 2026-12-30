# 4.6 The node contract

<a id="s4-6"></a>

These rules bind the author of a node, and say what the graph promises in return. For example, `process` writes every sample
of every audio output, and writes zeros when it has nothing to say ([R79](#r79)).

<a id="r40"></a>**R40.** `prepare` shall build the node's DSP for the `RenderConfig` of the `PrepareContext` it is given and return, together, the Declaration and the
processor. It may allocate, lock and fail and is never called from the audio thread. A node has one `prepare` per
processor.

*Test* (`node`): `prepare_is_called_once_per_processor_with_the_config_the_node_rig_keeps`.

<a id="r41"></a>**R41.** `Graph::add` shall run `prepare` under a `Fuse`. A call whose fuse reports a panic is mapped to
`PrepareError::Panicked`; the node is not inserted and the graph is not poisoned.

*Test* (`tutti-graph`): `a_node_the_graph_refuses_comes_back_and_the_graph_is_unchanged`.

<a id="r42"></a>**R42.** A processor shall not allocate, lock, wait, call `tracing`, `log` or a print macro, or keep a
reference from `io` past the call. What it has to say it logs with `tutti-rt-log`'s macros
([R128](../renderer/panics-logs.md#r128)). `process` is never called with no frames.

`end`, the call of a removed node ([R150](../graph/edits.md#r150)), and `release`, that of a removed wire
([R152](../graph/edits.md#r152)), keep the same rules. `end`, `release` and `wakes` have defaults, and `wakes`
allocates, locks and waits for nothing either ([D70](../model/boundary-types.md#d70)).

There is one exception to the rule on waiting. A node whose block is made in another process, as a plugin's in a server
is, may wait for that block in `process`, and only there, until a time limit the app gave the node.

Past the limit it shall write silence, count the block as lost, and not wait for that block again.

*Test*
- (`node`): `the_processor_trait_has_process_and_defaulted_end_release_wakes_and_adopted`;
- `io_has_no_loss_counter_and_no_log`;
- `a_zero_frame_block_is_refused_and_leaves_the_node_rig_as_it_was`;
- (realtime) `every_entry_point_of_io_runs_without_allocating_at_f64`.

<a id="r43"></a>**R43.** A processor shall never latch a NaN or an infinity from its input: a block that wrote one is passed on and its
recursive state is cleared after it.

*Test:* a rule on node authors (`tutti-graph-contract`): `a_latched_nan_is_caught` and
`a_node_silent_for_good_after_a_nan_is_caught`.
The graph's own part is `nan_infinity_and_subnormal_values_pass_through_every_operation_and_nothing_latches`.


<a id="r45"></a>**R45.** The graph shall read a node's widths, event rates and latency only from its Declaration; no `Processor`
method returns one.

*Test:* none; by construction (types).

<a id="r46"></a>**R46.** `Io` shall give a node one reading of time, `Io::output_frame`, equal to `(f +
A).saturating_sub(a(n))` ([D48](../model/node-interface.md#d48)), whether it follows on from the node's last block,
`Io::output_follows_on`, and no other time fact.

`output_follows_on` shall be `true` where the node had a call in the block before and `output_frame` is the frame after
that call's last one, and `false` otherwise: on the node's first call, on the first call after a skip (the call a debug
build makes in place of a first skip counts as that skip), and where a commit moved `(f + A) − a(n)` or its saturation
at 0 did.

A fact the session owns is published state a node reads at `io.output_frame()`; a fact already in `RenderConfig` or `Io`
is not repeated. A block is never split for transport, loop or tempo.

*Test*
- (`node`): `output_frame_is_the_saturating_value_of_f_plus_a_less_arrival`;
- `a_node_with_no_in_wire_records_f_plus_a_and_an_output_records_f`;
- `a_node_with_no_outputs_records_the_frame_of_its_input_whatever_its_latency`;
- `io_gives_the_output_frame_whether_it_follows_on_the_ports_and_the_silence_reports_and_nothing_else`;
- `an_io_reads_follows_on_only_where_the_output_frame_is_the_end_it_is_given`;
- `the_rig_reads_follows_on_from_the_frames_and_the_skips_of_its_calls`;
- (`tutti-graph`): `a_latency_change_that_moves_the_alignment_breaks_every_node_it_moves_and_no_other`;
- `a_latency_change_under_the_alignment_breaks_only_what_arrives_later_for_it`;
- `the_first_block_after_a_skip_does_not_follow_on_and_the_next_does`;
- `the_block_after_the_one_a_debug_build_checks_does_not_follow_on`;
- `a_skip_reads_as_a_break_although_a_latency_change_brings_the_frame_back`;
- `a_node_that_arrives_after_the_alignment_follows_on_once_its_frame_leaves_0`.

<a id="r78"></a>**R78.** Every view `process` is given shall have exactly the width of its port's `ChannelMap` and
`block_frames` frames.

The inputs and outputs of one `NodeCall` never alias, except a mut port, whose input and output are one occupant
([D69](../model/boundary-types.md#d69)): an operation never writes over a value it reads otherwise
([D53](../model/storage.md#d53) is strict). Two input ports fed by one value share its range and are read only.

An unwired input port, or a silent value, is read through the silence buffer.

*Test*
- (`node`): `every_view_has_its_ports_width_and_the_blocks_frames_even_for_a_short_block`;
- (`spec` verify): `two_values_that_are_live_together_in_one_place_are_refused`;
- `an_operation_never_writes_over_a_value_it_reads`.

<a id="r79"></a>**R79. Outputs.** An audio output holds nothing of use on entry: the renderer has filled the block's
frames with `0.0`, or with NaN in a debug build ([R116](../renderer/nan-fill.md#r116)).

`process` shall write every sample of every audio output it has, on every call, and shall not read an output sample
before writing it; a node with nothing to say writes silence. A plugin adapter silences any channel its plugin leaves
unwritten (outside this repository).

An event output is empty on entry (the renderer clears it); no push is a block without events.
[T5](../renderer/determinism.md#t5) depends on this rule ([D16](../model/program.md#d16)).

*Test* (`node`): `the_node_rig_poisons_the_outputs_so_a_node_that_skips_a_sample_or_reads_first_is_caught`; (`tutti-graph`):
`a_frame_a_node_skips_reads_as_nan_in_a_debug_build_and_as_silence_in_a_release_build`. The adapter is outside this repository (its own suite).

<a id="r80"></a>**R80. Events.** An `Events` input shall be sorted by offset, non-decreasing, with events at equal
offsets in the source order of [R16](nodes-wires.md#r16), and every offset below `block_frames`.

`EventWriter::push` shall refuse an event and return it in the error, storing nothing and never waiting, when its offset
is at or past `block_frames` (`PastBlock`), when it is before the offset of the last event pushed this block
(`OutOfOrder`; an equal offset is accepted), or when the port holds its slots or the event is past the port's rate
(`Full`, [R139](event-rates.md#r139)); when several apply, the first in that order names the refusal.

*Test* (`node`): `pushes_are_checked_against_the_blocks_frames_and_the_ports_capacity`; `an_event_that_is_past_the_block_and_out_of_order_is_past_the_block`.

<a id="r82"></a>**R82.** A port index shall mean a position in the Declaration of the node that holds it, and nothing
else.

`Io` resolves every index through the node's own port table; the one check is a bounds compare of the index against the
table's length, once per lookup, the same in every build.

An index from another node cannot reach another node's buffers; if it is out of range it panics and the node's fuse
turns the panic into silence ([R52](../renderer/failure.md#r52)).

*Test* (`node`): `an_out_of_range_index_panics_in_that_call_and_the_fuse_silences_the_node_alone`;
`an_index_that_is_in_range_names_this_nodes_own_port_at_that_position`.

<a id="r83"></a>**R83.** `mode` shall stay in `RenderConfig`, mirroring the processing setup the plugin formats ask for
(VST3 `ProcessSetup.processMode`, CLAP's activate with its render setting, AU's offline render). One `RenderConfig` is
given to every node's `prepare` and kept by the `Graph`.

Prepared `Realtime`, every participant shall work inside a `tutti_rt_scope::RealtimeScope` while it renders, the output
callback included, so that a checking allocator or lock refuses an allocation, a free or a wait there; prepared
`Offline`, it may block and allocate.

In either mode every participant shall render with denormal floats flushed to zero
(`flush_denormals::with_no_denormals`), and the calling thread's own mode is back once the render returns.

*Test*
- (`node`): `prepare_is_called_once_per_processor_with_the_config_the_node_rig_keeps` (equal config);
- (`render`, `realtime.rs`):
  `a_realtime_render_calls_every_node_and_the_output_callback_inside_a_realtime_scope_and_an_offline_one_none`;
- `every_node_call_and_the_output_callback_flush_denormals_and_the_calling_thread_gets_its_mode_back` (both at 0 and 2
  workers).

<a id="r84"></a>**R84.** There shall be no capability traits: a node implements `Node` and nothing else in the graph's view. Port shape is
data in the Declaration, because a plugin's ports are known only after loading.
What a node needs done elsewhere it hands over as a value ([D81](../graph/beyond-a-commit.md#d81)), which is not a
trait the graph looks for on the node.

*Test* (`node`): `the_public_traits_are_the_nodes_its_work_and_the_index_bound`.

<a id="r85"></a>**R85.** A node owns its own counters (a `Counter<Losses>` for the events it could not push); the
session reads them. `Io` has no `count_lost`; what a node logs goes through `tutti-rt-log`'s macros
([R128](../renderer/panics-logs.md#r128)).

The renderer counts, for each node, the events its outputs refused past their rate (`NodeMetrics::refused_events`,
[R139](event-rates.md#r139)). A delay line loses nothing ([D80](../model/editing.md#d80)). A push a node's output
refuses is returned to the node ([R80](node-contract.md#r80)).

*Test* (`node`): `a_node_that_counts_its_refusals_owns_the_count`; `io_has_no_loss_counter_and_no_log`.

<a id="r151"></a>**R151. Rest values.** A call that reports idle may name, with `Io::rest_audio(port, channel, value)`,
the value a channel of an audio output or in-place port rests at; a channel it does not name rests at `+0.0`, and a
report lasts one call.

The node thereby states that, while every audio input is silent, no event arrives and `wakes` would answer `false`, each
later call would write exactly those bits into every frame of every channel, give no event and leave its state
unchanged.

The samples of the reporting call itself are not constrained: they may be the ramp that arrives at the value.

In every skipped block the outputs shall read as those values, bit for bit, so honouring the report changes no output
bit. An output whose every channel rests at `+0.0` is silent ([D70](../model/boundary-types.md#d70)), its memory
untouched.

Any other is filled in that block, at most its width times the block's frames, with no allocation: its memory is other
values' between two blocks. To every reader it is then sound, and a node downstream of it is called.

*Test*
- (`tutti-graph`): `a_skipped_node_reads_as_its_rest_value_in_every_block`;
- `each_channel_rests_at_its_own_value_bit_for_bit`;
- `a_render_that_skips_resting_nodes_is_the_one_that_calls_them`;
- `a_node_that_ramps_to_its_rest_value_is_heard_ramping_then_resting`;
- `a_woken_node_names_its_rest_values_again_and_one_it_does_not_name_is_zero`;
- `a_node_resting_at_zero_on_every_channel_is_read_as_silent`;
- `a_report_of_a_rest_value_the_node_does_not_write_is_counted`;
- `a_render_with_resting_nodes_is_the_same_on_one_thread_and_on_four`;
- `the_rig_reads_a_skipped_node_as_the_renderer_does`;
- (`node`): `a_rest_value_for_a_channel_past_the_ports_width_is_refused_by_name`;
- `a_table_takes_one_rest_slot_for_each_channel`.

<a id="r166"></a>**R166. Blocks.** For the same inputs, events and published values at the same frames, a processor
shall give the same samples and events however the frames are cut into blocks. A block's length belongs to the device,
not to the sound.

*Test* (`tutti-graph-contract`): `an_output_that_depends_on_where_the_stream_is_cut_is_caught`.

<a id="r167"></a>**R167. Joining.** A node that joins a playing graph shall begin settled, as if it had heard silence
until then, unless it begins something of its own at its first call, such as a phase or a random stream, or says where
a running song is.

*Test* (`tutti-graph-contract`): `a_node_that_counts_the_frames_it_was_called_for_is_caught`.

<a id="r168"></a>**R168. Sample types.** A node built for both `f32` and `f64` shall give the same stream at both, to
within a bound its author states.

*Test* (`tutti-graph-contract`): `a_node_whose_f32_output_strays_from_its_f64_output_is_caught`.
