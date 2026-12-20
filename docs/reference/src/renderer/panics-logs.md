# 6.9 Panics and logs on the audio thread

<a id="s6-9"></a>

The policy of `tutti-rt` (`panic-and-log-policy.md`) is in force. A fault or a message on the audio thread reaches the app in
full, on the control side, and costs the audio thread no I/O, no formatting and no wait. One path carries every line the audio
thread logs, a caught panic included. The crates are `tutti-rt-panic` (the guards, `PanicSite`, `install_hook`), `tutti-rt-log`
(the macros, `Record`, the per-thread batch, the rings and `emit`), `tutti-graph-render` (the flush after each call, the
`LogDrain`) and `tutti-graph`, which re-exports the drain. The node crate has no log type and no log dependency ([D79](panics-logs.md#d79)).

<a id="r127"></a>**R127.** The audio thread shall never log directly: it calls no `tracing`, `log` or print macro and formats nothing, because a
subscriber may allocate, lock or write a file. A node logs with `tutti-rt-log`'s macros, which make a record on the thread.

*Test* (`render`): `rendering_allocates_and_frees_nothing` (its nodes log nothing); (`tutti-rt-log`):
`the_audio_side_allocates_and_frees_nothing`.

<a id="r128"></a>**R128.** A line shall be a fixed-size `Copy` record, `tutti_rt_log::Record`: level, target, message (`&'static str`s), its
`Location`, up to `MAX_FIELDS` (3) named values, up to `TEXT_CAPACITY` bytes of copied text, a source, a time and a repeat count.
Each thread holds up to `BATCH_CAPACITY` distinct records between two flushes: a record that repeats one already in the batch (same level,
target, message, location and values, no text) adds to its repeat count, and a distinct record past the capacity is counted
lost.

*Test* (`tutti-rt-log`): `a_repeated_record_adds_to_the_count_of_the_first`;
`a_distinct_record_past_the_capacity_is_counted_lost_and_a_repeat_is_not`; `a_record_with_text_never_repeats_another`;
`text_is_cut_at_a_char_boundary_within_the_capacity`; (`render`): `a_record_a_node_logs_names_the_node_and_the_block_it_was_logged_in`.

<a id="r129"></a>**R129.** After each node call the participant shall move its thread's records into its own ring with `Sender::flush(node, block
start)`: an `rtrb` ring of the builder's `log_capacity` records (default 1024), one for the calling thread and one for each
worker, made with the renderer. A full ring refuses the newest record and counts it. Nothing on the audio thread waits for room.
The renderer sets each participant's level from the shared `MaxLevel` once per block.

*Test* (`tutti-graph`): `a_ring_past_its_capacity_counts_what_it_refused`; `the_drain_hands_over_each_record_a_node_logged_once`;
(`tutti-rt-log`): `a_full_ring_refuses_the_newest_and_counts_it`; `records_cross_to_another_thread_in_order`.

<a id="r130"></a>**R130.** The control side shall drain the rings through the `LogDrain` the renderer is made with, when the app calls `drain`, and
emit each record with `tutti_rt_log::emit` as the `tracing` event its level's macro would have sent where it was made: the
record's level, target, file and line, its message, its named values as fields, and `source`, `time`, `text` and `repeats`
beside them. The app chooses the subscriber; the library installs none. Each drain sets the audio thread's level to
`LevelFilter::current()`, the most verbose level a subscriber wants, unless the app fixed it (`set_max_level`); a record above
the level is never made.

*Test* (`tutti-graph`): `with_no_level_fixed_the_audio_thread_logs_at_the_level_tracing_wants`; (`tutti-rt-log`):
`a_record_is_one_event_of_its_own_target_level_and_place_with_its_values_as_fields`;
`a_subscriber_filters_a_record_by_its_own_target`; `a_record_no_subscriber_wants_is_not_sent`;
`a_record_above_the_threads_level_is_dropped_and_not_counted`.

<a id="r131"></a>**R131.** Every loss of the log shall be a count the app can read, cumulative and never cleared on read: `LogDrain::lost()`, a
`Lost` of the records a thread logged past its batch (`batch_full`) and the records a full ring refused (`ring_full`), summed
over the participants. The log is diagnostics; the counts are the interface.

*Test* (`tutti-graph`): `a_ring_past_its_capacity_counts_what_it_refused`; (`tutti-rt-log`):
`a_loss_past_the_capacity_is_counted_at_the_flush`.

<a id="r132"></a>**R132.** Every node call on the audio thread shall run in a guard, the node's `Fuse` (the node stops after one panic); a panic
outside a guard on the audio thread is a bug in tutti and is not caught. A caught panic shall fuse its node, which is not called
again and whose outputs read silence from that block on, and shall set `NodeMetrics::has_panicked`. This holds with or without the
hook of [R133](panics-logs.md#r133).

*Test* (`render`): `a_node_that_panics_is_not_called_again_its_output_reads_silence_and_its_panic_is_logged`; (`tutti-graph`):
`a_refusal_before_a_panic_is_counted` (render `events`).

<a id="r133"></a>**R133.** The library shall never set the global panic hook. `tutti_rt_panic::install_hook()` is the app's, opt-in, called once. It
takes the previous hook and installs one that, inside a guard (a thread-local depth the guards raise and lower), copies the
location and up to a fixed number of bytes of the message into a `Copy` record, `PanicSite`, in a thread-local cell and returns,
with no I/O, no backtrace and no formatting; outside a guard it calls the previous hook unchanged. The guard returns the site with
the caught panic (`Payload::site`), `None` when the hook is not installed.

*Test* (`tutti-rt-panic`): the tests of `hook.rs` and `no_hook.rs`.

<a id="r134"></a>**R134.** The graph shall log a caught panic as one error record, `Record::from_panic("tutti_graph", &site)` when the hook gave a
site, through the flush of [R129](panics-logs.md#r129), with the node as its source. The caught payload shall never be freed on the audio thread: it
moves into the node's state, which the control side drops.

*Test* (`render`): `a_node_that_panics_is_not_called_again_its_output_reads_silence_and_its_panic_is_logged`; (`tutti-rt-log`):
`a_caught_panic_becomes_an_error_record_at_its_location_with_its_message`.

<a id="r135"></a>**R135.** The state of the hook shall be a `const`-initialized thread-local of a `Copy` type with no `Drop`, so its first access
allocates nothing and registers no destructor, and the hook shall not panic: no indexing, no `unwrap`; a panic inside a hook
aborts the process.

*Test:* the hook's tests in `tutti-rt-panic`.

<a id="r136"></a>**R136.** The crates of the render path, `tutti-graph-pool` and `tutti-graph-render`, shall deny `clippy::panic`,
`clippy::unwrap_used`, `clippy::expect_used` and `clippy::indexing_slicing` outside tests, each use carrying an `#[expect]`
with its reason, so a panic in tutti's own render code is a lint error, not a runtime event. The guard exists for the nodes and
plugins tutti did not write. The node crate's audio-side views and the control-side crates (`-spec`, `-plan`, `-memory`,
`tutti-graph`) follow [R149](failure.md#r149) and do not carry the lints.

*Test:* by the lint gate of the workspace; no test.

<a id="r137"></a>**R137.** Process isolation is the dependable protection for plugins: the out-of-process host contains a plugin's crash, a memory
fault included. The in-process guard contains panics only, and is a convenience.

*Test:* none here; the out-of-process host is outside this repository (its suite).


**Known limits** (documented, not fixed):
- A panic is never free. std boxes the payload and the unwinder allocates its exception object: two allocations even for a
  literal message ([R34](../requirements/audio-thread.md#r34)). The hook removes the I/O, the backtrace and the formatting; it cannot remove these.
- The unwinder's table lookup may lock. With glibc 2.35 or later and libgcc 12 or later it uses `_dl_find_object`, which takes
  no lock; older systems go through `dl_iterate_phdr`, which does. macOS and Windows are to be measured.
- A formatted message (`panic!("{x}")`) is built into a `String` by std before the hook runs; a literal message costs nothing extra.
- A later `set_hook` by anyone replaces the hook of `tutti-rt`: the app installs it last, or wraps it.
- `panic = "abort"` disables containment entirely, and a panic in a `Drop` during unwinding aborts the process, as in all Rust.
- The message is truncated to the record's inline capacity.
- Not adopted: an opt-in global allocator that serves requests inside an `RtScope` from a per-thread block and counts them. It
  would bound a panic's allocations; it costs a branch on every allocation in the process. Recommended only if a measured glitch
  shows the allocations matter.

<a id="d79"></a>**D79 Logging.** A node logs with `tutti-rt-log`'s macros, as it would with `tracing`: `warn!(channel = ch, "message")`, with
`name = value` pairs and a literal message that is never formatted; the target defaults to the node's module path. Each thread
holds its records in a thread local. The renderer sets each participant's level once per block from the graph's `MaxLevel`
(`tutti_rt_log::set_max_level`) and, after each node call, moves the thread's records into the participant's ring with
`Sender::flush(node.get(), block_start_frame)`; a caught panic is logged as `Record::from_panic("tutti_graph", &site)` before
that flush. `Renderer::new` returns the `LogDrain` of the participants' rings with the renderer: `Send` and `Sync`, apart from the
graph, so it can live on any control thread. `drain()` emits each waiting record with `emit`, as a `tracing` event at the
record's level, and `drain_with(f)` hands each to the app instead; nothing drains on its own, and a full ring counts what it
refuses (`lost()`). Each drain sets the shared `MaxLevel` to `tracing`'s `LevelFilter::current()`, the most verbose level a
subscriber wants, unless `set_max_level(Some(level))` fixed it.
