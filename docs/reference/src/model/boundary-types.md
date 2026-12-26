# 2.11 The plan's boundary types

<a id="s2-11"></a>

This chapter answers what the compiler may choose and what is fixed by the graph, and then defines three things a plan can
express: nodes that work in place, event memory and skipping silent nodes.

A gain declared with `audio_in_place`, for example, gets one buffer holding its input and scales it there.

Strategies write a plan; the renderer reads it; the verifier judges it. The types between them are the stable
boundary, as MIR is for rustc's passes: a change of algorithm changes a strategy, never these types, the verifier
or the renderer. The boundary is the general form of Definition 4, so no strategy's restriction is written into it.

<a id="d68"></a>**D68 The boundary.** A plan consists of:

- **`Program`:** the values, operations, delay lines and outputs ([2.4](program.md#s2-4)). It is forced by the graph (G2, V5), and no
  strategy chooses any part of it.
- **The order:** tasks that partition the operations into non-empty ordered chains, and any graph over the tasks that
  `TaskGraph::build` makes (acyclic by construction) whose order implies every data edge (V2).

  A level order, a transitive reduction, a graph with storage edges added, and a static list per participant are all
  instances of it. The verifier does not require any of them.
- **The placement:** one arena per kind of value (audio samples of `F`, event slots), with an offset for each
  value. Size classes, best fit and chain covers are ways of choosing offsets, not types.
- **The hints:** a priority per task, and (reserved) a participant per task. A hint never changes the bits or the
  safety of a render; the verifier checks only that a hint exists for each task.

**R125.** The renderer and the pool shall depend only on the boundary types, never on how a strategy chose them.
A strategy shall write only the boundary types; anything a strategy needs that they cannot express is a change to
the boundary, made together with the verifier.

**R126.** The boundary carries no serialized format. It is stable across algorithms, not across versions. The board
stores graphs, never plans.

<a id="d69"></a>**D69 `AudioInPlace` ports and ties.** In-place processing is a port kind, not a node trait, named in
std's vocabulary: the node receives the port as `&mut`, as `get_mut` sits beside `get`. `AudioInPlace` is a fifth
`PortKind` beside `AudioInput`, `AudioOutput`, `EventInput` and `EventOutput`, declared with
`Declaration::audio_in_place(map)`.

An in-place port has one channel map and is both a wire's destination (its wires sum into it, as into an input) and a
wire's source (its result is read, as an output).

Wire ends are typed by two sealed traits: `AudioSource`, implemented by `AudioOutput` and `AudioInPlace`, and
`AudioSink`, implemented by `AudioInput` and `AudioInPlace`.

- **Semantics.** `Io::audio_in_place(port)` returns one `PlanesMut` that already holds the port's input; what the node
  leaves in it is the port's output.

  An `AudioOutput` also gives a `PlanesMut`, but one that starts unwritten (as a `MaybeUninit`) and must be written
  whole; an `AudioInPlace` starts initialized with the input (as a `&mut T`). The node transforms that buffer, and
  whatever it does with it is its meaning.

  The node never sees two buffers, so it makes no promise to read before it writes, and the borrow checker forbids
  aliasing.
- **Topology semantics.** To the graph an `AudioInPlace` port is a by-value map of its input, done in place when the input is
  consumed, as std's `into_iter().map(f).collect()` reuses its source's allocation; when the input is still read
  elsewhere it is cloned first (the `Copy` below).
- **Ties.** Lowering ties the port's input value `x` to its output value `y`. Tied values form one **occupant** (a union
  of ties) with one offset, whose lifetime runs from `x`'s writer to `y`'s last reader.

  V3 is stated over occupants, unchanged: occupants whose memory overlaps are ordered by `⊲`. A value with no tie is an
  occupant on its own.
- **Consumption.** A tied input is consumed: every other reader of `x` comes before the tying operation, and `x` is not
  the silence buffer, an output value or a delay ring. The verifier checks this (V2).

  When `x` is still needed, lowering inserts a `Copy` operation `x → x′` and ties `x′`, as a compiler's two-address pass
  inserts a copy for a tied operand.

  The node starts from a buffer equal to `x` either way, so the bits are the same with or without the copy (C2).
- **Plugins.** A CLAP audio port with an `in_place_pair` is declared as an in-place port; a VST3 or AU plugin that
  supports in-place processing may be. Every other plugin port is ordinary.

<a id="d71"></a>**D71 The event arena and `EventInPlace`.** Event values share one arena of slots, as audio values share
samples: a value is `arena[offset .. offset + rate]`, with a count per value that resets each block.

Writers and readers use the two views of `tutti-events` only (`EventsMut::new` over slots and a count, `Events::new`
over the stored slice), so event storage has one representation; an owned buffer of `tutti-events` is the same slots and
count. Placement packs event values by lifetime with the audio placement.

`EventInPlace` is the event twin of `AudioInPlace` ([D69](boundary-types.md#d69)): the node gets an `EventsMut` holding
its input events, edits them through `values_mut` and `retain` (the two edits that keep the events sorted) or pushes,
and lowering ties or copies as for audio.

Its output's rate is `b + 1 ×` the rate of its own input, with `b` the events its declaration says it may add, so an
edit never truncates ([D72](delay-lines.md#d72)).

A wire end names its kind in its type (an output or an in-place port for a source, an input or an in-place port for a
sink); no port index encodes a kind.

<a id="d70"></a>**D70 Silence.** Silence is constant propagation of zero at run time. It changes no boundary type: `Program`, the
plan and the verifier are unchanged, and the executor still takes every task.

A final call ([R150](../graph/edits.md#r150)) is never skipped, and a report of idle in it says nothing.

- **States.** Each value has a state per block, silent or sound. A silent audio value reads as `+0.0` in every sample,
  bit for bit; a silent event value holds no events. The instance keeps one atomic byte per value.

  The writer stores it and later readers load it with `Relaxed`, because the executor's counters already order the
  writer's task before every reader's.
- **Reading.** A silent value is read through the plan's silence buffer, never through its arena memory, so silence
  costs no fill. The silence buffer is as wide as the widest value of the program; `Plan::verify` derives that width and the plan keeps it ([D74](plan.md#d74)). An `AudioInPlace` port whose input is silent is filled with zeros when its node runs.
- **Transfer rules:**
  - **`Sum`.** Silent if every input is silent. Otherwise it is defined as the left fold, in its fixed order, of its
    inputs with sound: the first is copied and the others are added.

    When it leaves a silent input out, `+0.0` is added to the result: a `-0.0` becomes `+0.0` and every other value
    stays, so a silent input, from a skipped node say, sums as one that wrote `+0.0`.
  - **`Copy` and ties.** These carry the state of their source.
  - **A delay.** Silent when its read window lies wholly in frames written silent. Each ring keeps the frame since which
    everything written has been silent. While that stretch is shorter than the ring, a silent block writes zeros; once
    it reaches the ring's length, writes stop.

    A ring that takes over from a smaller one ([2.10](editing.md#s2-10)) keeps the delay shortcut off while it still
    reads the older ring.
  - **`NodeCall`.** Skipped, with every output silent or at its rest values
    ([R151](../requirements/node-contract.md#r151)), when the node is idle, every audio input is silent, every event
    input is empty and the node does not wake.

    A running node may mark an audio output silent and leave it unwritten; it then counts as written. A node whose fuse
    has blown has its outputs marked silent.
- **Idle is the node's report.**

  At the end of a call, a node may report idle (`Io::report_idle`): while its inputs stay silent, no event arrives and
  nothing it reads outside its ports changes, its outputs stay silent (as `+0.0`) or at the values it names for them
  ([R151](../requirements/node-contract.md#r151)), it gives no event and its state does not change.

  The default is not idle, so a node that never reports idle is never skipped. A skipped node is not called; a node that
  keeps time catches up from `Io::output_frame` on its next call, in which `Io::output_follows_on` is `false`.

  A node with an event left to give does not report idle.
- **The report is checked in a debug build.** A report may be made in the call in which the node's sound ends or it
  gives its last event, so one block cannot tell it from a report of a node that has more to give.

  Where a call reports idle and leaves a sample whose bits differ from its channel's rest value in an audio output (a
  marked one reads `+0.0`), or is of a node with an event output or in-place event port, the block that would first skip
  the node calls it instead, on its silent inputs, with no input event and no wake.

  The call counts as the skip it stands for: its audio outputs read as the report it checks left them, its event outputs
  hold no event, and the node is skipped from then on.

  It pushes into event ports of its own, built with the instance in a debug build, so the rates of the node's ports and
  its `refused_events` count are as a skip leaves them.

  A node that writes a sample that differs from its rest value then, or pushes an event (one the rate refuses included),
  breaks the contract, and is counted once in `NodeMetrics::idle_breaches` and logged as one error record.

  It is not fused and nothing panics, since a panic allocates on the audio thread. The scan reads at most each output's
  width times the largest block. A release build checks nothing.

  *Test*
  - (`render`): `a_node_that_writes_silence_and_reports_idle_is_not_called_again`;
  - `a_node_whose_sound_ends_in_the_call_that_reports_idle_is_checked_once_and_then_skipped`;
  - `checking_a_node_that_reported_idle_over_sound_allocates_nothing`;
  - `a_node_that_reports_idle_and_keeps_writing_sound_is_counted_with_no_allocation`;
  - `a_node_that_reports_idle_and_keeps_writing_sound_reads_silence_and_is_logged`;
  - `a_node_that_reports_idle_and_keeps_writing_sound_in_place_is_counted`;
  - `a_node_that_reports_idle_and_then_gives_an_event_is_counted_with_no_allocation`;
  - `the_event_of_a_node_checked_while_idle_reaches_no_input_and_is_logged`;
  - `a_node_that_gives_its_last_event_as_it_reports_idle_is_checked_once_and_not_counted`;
  - `an_event_discarded_by_the_check_takes_no_room_of_the_ports_rate`;
  - `an_event_the_rate_refuses_in_a_check_is_counted`;
  - `a_node_that_reports_idle_and_then_gives_an_event_in_place_is_counted`;
  - (`tutti-graph`): `a_node_keeping_a_non_zero_output_and_never_idle_renders_as_one_called_every_block`.

- **Wake is the node's answer.** A node may read cells of its own, which the graph does not see
  ([R17](../requirements/nodes-wires.md#r17)).

  So before the renderer skips a node it calls `Processor::wakes`, under the node's fuse, exactly once for that node in
  that block, and never in a block the node would be called in anyway. On `true` the node is called in that block. The
  default is `false`.

  `wakes` is given what a call in the block would be: its output frame, with the alignment and the node's arrival in it,
  and its length.

  So a node that knows the output frame it next has something to do at reports idle and answers `true` from the block
  that reaches that frame.

  A node that reports idle and reads cells compares, in `wakes`, every cell it aims at against the value it last read;
  it allocates nothing, locks nothing, waits for nothing and loops only up to a bound fixed when the node is built.

  A write that completes between two blocks is heard exactly: the node reads it in the block a node called all along
  reads it in. A write that races a running block has no guarantee.

  *Test*
  - (`render`): `a_skipped_node_that_wakes_is_called_in_that_block`;
  - `a_skipped_node_that_does_not_wake_stays_skipped_and_is_asked_once_a_block`;
  - `wakes_is_not_asked_of_a_node_that_would_be_called`;
  - `asking_a_node_whether_it_wakes_allocates_nothing`;
  - `a_panic_in_wakes_fuses_the_node_as_one_in_process_does`;
  - (`tutti-graph`): `a_node_asleep_until_a_frame_is_called_in_the_block_that_has_it`;
  - (`node`): `the_rig_calls_an_idle_node_that_wakes_and_skips_one_that_does_not`;
  - `a_panic_in_wakes_fuses_the_node_in_the_rig`;
  - `the_rig_gives_wakes_the_output_frame_and_length_of_the_block`.

- **Node API.** `Io` has five methods for this: `audio_input_is_silent(port)`, `audio_in_place_is_silent(port)`, `silence_audio_output(port)`,
  `rest_audio(port, channel, value)` and `report_idle()`; the inputs view `Io::audio()` returns carries the same flag of each input (`AudioInputs::is_silent(port)`). `Processor` has
  the defaulted method `wakes`. There is no new trait and no declaration field.
- **Contract.** Rendering a node through sound, silence and sound again gives the same bits and events whether its idle
  reports are honoured or dropped. A node that reports idle but would write bits other than its rest values, or that changes its state while silent,
  breaks it.
- **Plugins.** CLAP maps onto it directly: `CLAP_PROCESS_SLEEP` is idle, and `constant_mask` carries the states both
  ways. VST3 maps through `silenceFlags` both ways, with idle once the plugin's tail has elapsed.
- **Metrics.** The instance counts the calls skipped and the frames written into rings in each block.
- **Mute and deactivation are not silence.** Mute is a declicked gain to zero; downstream savings follow once tails
  ring out. Deactivating a node is a session matter: it removes the node or stops wiring it.

**The expressibility table.** This is the test of the boundary: every challenger on the board, and what it needs.

| Challenger | Lifts | Expressible? |
|---|---|---|
| Stage barriers (the baseline) | none | Yes: a level order. |
| Dependency counting, b-level priority | S1, S3 | Yes: the order and a hint. |
| Storage edges ([D64](../../../dev-guide/src/strategies/policy.md#d64)) | S2 | Yes: edges added to the order. |
| Cost-aware clustering, a minimum task cost | S5 | Yes: a different partition into tasks. |
| Size classes, best fit, chain cover | S6 | Yes: offsets. |
| Static per-participant lists, affinity | S8 | Yes: the reserved participant hint. |
| In-place reuse | G4 | Yes, by [D69](boundary-types.md#d69): an `AudioInPlace` port ties its input and output into one occupant. |
| Skipping silent work | S7 | Yes, by [D70](boundary-types.md#d70): a per-block state of each value, kept by the instance; `Program`, the plan and the verifier are unchanged. |
