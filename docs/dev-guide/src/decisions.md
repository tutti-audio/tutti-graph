# Appendix: Decisions

<a id="decisions"></a>

The owner's decisions on the design, the way RFCs record decisions for rustc. An entry says what was decided, when, and where
the reference states it. A retired entry stays so that its id is never reused. Dates are `YYYY-MM-DD`.

## Open

<a id="o26"></a>
- **O26. The spin budget follows the driver.** (owner, 2026-12-18) The budget is fixed when the pool is built, and the session
  builds a new pool on a change of device, rate or buffer size; the figures are set by a benchmark. The default is 250 µs for the
  caller and 15 µs for a worker, on a `web-time` monotonic clock; `ThreadPoolBuilder::new()` takes nothing.

## Decided

<a id="o36"></a>
- **O36. The declaration is a plain value the graph checks.** (owner, 2026-12-21) `Declaration::new()` returns the declaration
  itself and each port call and `set_latency` take `&mut self`; there is no builder and no `build`, as `std::process::Command` has
  none: its errors surface where it is handed over. `Declaration::check` makes the checks `build` made (`TooManyPorts` per kind, then
  the rate errors, in the same order), and `Graph::add` and the node rig (`NodeRig::new`, `NodeRig::prepare`) call it on the declaration
  a node returns, refusing with `PrepareError::Declaration`; a processor of a refused declaration is dropped and never run, so an index
  reaches an `Io` only through a declaration that passed. `check` is public because the graph crate and the node rig, in different crates,
  both accept declarations from nodes. The in-place getters are `audio_in_places` and `event_in_places`, since `audio_in_place` and
  `event_in_place` add a port. This follows O35 and keeps its guarantee. See [D3](../../reference/src/model/node-interface.md#d3),
  [D49](../../reference/src/model/node-interface.md#d49) and [R8](../../reference/src/requirements/nodes-wires.md#r8).
<a id="o35"></a>
- **O35. The builder returns each index as the port is added.** (owner, 2026-12-21) `Declaration::new()` returns a
  value, and each port call (`audio_input`, `audio_output`, `audio_in_place`, `event_input`, `event_output`,
  `event_in_place`) takes `&mut self` and returns the index of the port it added; [O36](#o36) replaces the builder with the plain value and the check. This supersedes the
  2026-12-17 ruling that port indices come only from the finished declaration. That ruling protected a processor from an index
  the declaration never built: a port past `MAX_PORTS_PER_KIND`, or a position of another node. The guarantee that matters is
  kept: the declaration check ([O36](#o36)) refuses a kind past the bound, so an index reaches a processor, and so an `Io`, only
  through a declaration that passed, and an index type still has no public constructor. A node built with the new rule needs no second
  pass over its declaration to read its indices, and a relative rate names the index of an input as the input is added. A node
  with run-time port counts still uses `Ports::indices` and `iter`. See [D3](../../reference/src/model/node-interface.md#d3),
  [D49](../../reference/src/model/node-interface.md#d49) and [R8](../../reference/src/requirements/nodes-wires.md#r8).
<a id="o34"></a>
- **O34. One strategy, called directly.** (2026-12-20; the owner asked for no ceremony) The compiler's three steps
  (maximal chains, reduced task edges ranked by b-level, best-fit placement) are plain functions with no trait, `Strategy`
  value or argument; `compile` is a pure function of `(Topology, Lifetimes, Weights)`, and the crate's public items are
  `compile`, `draft`, `Weights` and `CompileError`. The stage design is no longer compiled. See
  [D66](strategies/policy.md#d66) and [R89](../../reference/src/requirements/compiler.md#r89).
<a id="o33"></a>
- **O33. A declaration holds exactly its ports.** (2026-12-20; the owner left the choice to the coordinator) With
  `MAX_CHANNELS` at 64 in tutti-buffers a `ChannelMap` is 258 bytes, and an inline `ArrayVec<_, MAX_PORTS_PER_KIND>` per kind
  made a `Declaration` 51 KB, which a debug build copied at every call until the stack overflowed. A boxed `ArrayVec`
  would reserve 64 entries per kind for every node. A declaration keeps a `Vec` of ports per kind ([O36](#o36)) and
  `Declaration::check` refuses a kind past the bound; the bound and the `u8` index are unchanged. See [R8](../../reference/src/requirements/nodes-wires.md#r8).
<a id="o31"></a>
- **O31. An edit that lowers a rate.** (owner, 2026-12-19; rewritten 2026-12-20) A model showed that a ring made per instance
  overflowed a delay at any commit, and a second that per-source floors refused the honest pushes of a relative node. The ring
  is carried across the swap, events carry their plan, and a wire drains. See [D80](../../reference/src/model/editing.md#d80).
<a id="o21"></a>
- **O21. What `Graph::output_latency()` reads.** (owner, 2026-12-19) The committed plan's, with a ticket (`Generation`) that
  says when the renderer runs it. See [D78](../../reference/src/graph/commit.md#d78).
<a id="o20"></a>
- **O20. Building the pool.** (owner, 2026-12-19) `Graph::builder()` builds it, with rayon's default and an optional spawn
  handler. See [D76](../../reference/src/graph/overview.md#d76).
<a id="o32"></a>
- **O32. One graph memory.** (owner, 2026-12-19) One growable `tutti_graph_memory::Memory` under one optional limit. See
  [D77](../../reference/src/graph/memory-limit.md#d77).
<a id="o11"></a>
- **O11.** (owner, 2026-12-18) `Graph::add` hands the node back in every variant of `AddError`
  ([R97](../../reference/src/graph/edits.md#r97)).
<a id="o27"></a>
- **O27.** (owner, 2026-12-18) The `Instance` holds the resolved flat tables the audio side walks, built once on the control
  side by `Instance::new` ([D23](../../reference/src/renderer/instance.md#d23)).
- **M13.** (owner, 2026-12-19) An event capacity is a rate: at most `κ` events in any `μ` frames. A line holds `κ·(⌈ℓ/μ⌉ + 1)`
  slots and never drops an honest source's events; a sum's rate is the sum of its sources' rates and has no ceiling. An over-rate
  event is refused at the push, returned (`PushError::Full`) and counted per node ([R138](../../reference/src/requirements/event-rates.md#r138) to [R141](../../reference/src/requirements/event-rates.md#r141)).
- **M14.** (owner, 2026-12-19) A node's panic runs the process's panic hook on the audio thread. The library installs no hook;
  the app installs `tutti_rt_panic::install_hook()`, which records the site inside a guard and does no I/O ([R133](../../reference/src/renderer/panics-logs.md#r133)).
- **M15.** (owner, 2026-12-19) The caller never writes a block length. `render` takes any number of frames and renders them in
  blocks of at most `μ` that only its own loop makes ([R32](../../reference/src/renderer/block.md#r32), [R87](../../reference/src/renderer/block.md#r87)).
- **M2.** (owner, 2026-12-19) Every crate without `unsafe` carries `#![forbid(unsafe_code)]` ([R22](../../reference/src/requirements/crates.md#r22)).
- **The structural review.** (owner, 2026-12-19) Handles ([R143](../../reference/src/graph/commit.md#r143)), resolved records and per-participant values ([R148](../../reference/src/renderer/instance.md#r148), [R144](../../reference/src/requirements/pool.md#r144)), planes
  ([R145](../../reference/src/requirements/compiler.md#r145)), the task graph by construction ([R146](../../reference/src/requirements/compiler.md#r146)), derived values ([R147](../../reference/src/requirements/verifier.md#r147)), the ranged `Latency` ([R142](../../reference/src/requirements/timing-lines.md#r142)), the push-time rate check
  ([R139](../../reference/src/requirements/event-rates.md#r139)) and relative rates ([R138](../../reference/src/requirements/event-rates.md#r138)). The order of the slot's send stays a convention of the caller ([R117](../../reference/src/graph/commit.md#r117)).
- **Names.** (owner, 2026-12-20) The model is `Topology`, the control half is `Graph<F>` and the audio half `Renderer<F>`
  ([D75](../../reference/src/graph/overview.md#d75)). The in-place port kinds are `AudioInPlace` and `EventInPlace`.

- **An audio input can have a label.** (owner, 2026-12-26) The code that wires a node has to know which input moves which
  parameter, and only the node knows it. The node gives the input a `PortLabel`, a number the graph never reads, as it never
  reads a `NodeKey`'s. The other choice was to put the parameter's cell into the declaration. It was refused, because the
  topology holds structure only ([R13](../../reference/src/requirements/nodes-wires.md#r13)).

- **A removed node's last block.** (owner, 2026-12-24) A node that asks gets `Processor::end` once, in one last block of
  the plan that has it, so it releases what it started over the wires as they were; events are what it guarantees, not a
  fade ([R150](../../reference/src/graph/edits.md#r150)).

- **Rest at a constant.** (owner, 2026-12-24) An idle node may name the value each channel rests at; the renderer fills
  it in every skipped block, so sums, delays and the plan are unchanged and nodes downstream are still called
  ([R151](../../reference/src/requirements/node-contract.md#r151)).

- **A removed wire's release.** (owner, 2026-12-24) A node that asked for a final call releases, over each event wire a
  commit removes from it, what that wire's receiver has of it, and over no other: MIDI pairs a Note On with a Note Off
  of the same sender. A wire is released by writing to it, so the sinks' other sources and the port's other wires hear
  nothing ([R152](../../reference/src/graph/edits.md#r152)).

- **The wait for another process.** (owner, 2026-12-24) A node whose block is made in another process may wait for it, up to
  a limit the app sets; a miss is silence and is counted ([R42](../../reference/src/requirements/node-contract.md#r42)). The
  alternative, taking the block one call later, keeps the audio thread from waiting but gives a plugin another latency in a
  server than in process, and one that adds up along a chain.

## Retired

<a id="o29"></a>
- **O29. In-place reuse.** (owner, 2026-12-19) Decided: see [D69](../../reference/src/model/boundary-types.md#d69).
<a id="o30"></a>
- **O30. Skipping silent work.** (owner, 2026-12-19) Decided: see [D70](../../reference/src/model/boundary-types.md#d70).
<a id="o18"></a>
- **O18. `render` with a block longer than `max_block`.** Retired: `render` splits any length into blocks ([R32](../../reference/src/renderer/block.md#r32)).
<a id="o23"></a>
- **O23. Chain fusion with parallel wires.** Retired: decided in [D51](../../reference/src/model/tasks.md#d51), which counts dataflow edges, so two wires from `u` to `v`
  are two edges and are never contracted.
<a id="o28"></a>
- **O28. `μ` in the type.** Retired: a plan holds for any `μ` and `compile` and `verify` take none, so no block can disagree with
  the renderer's ([R145](../../reference/src/requirements/compiler.md#r145)).
<a id="r104-retired"></a>
- **[R104](../../reference/src/graph/memory-limit.md#r104). An event-sum ceiling.** Retired: an event sum has no ceiling ([D72](../../reference/src/model/delay-lines.md#d72), [R141](../../reference/src/requirements/event-rates.md#r141)).
