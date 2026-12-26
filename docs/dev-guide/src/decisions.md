# Appendix: Decisions

<a id="decisions"></a>

This appendix answers "why is it like this?" for choices that could reasonably have gone another way. Each entry states
the design and the reason for it, and links the rule in the [Reference](../../reference/src/README.md) that binds it. Open it
before you propose to change one of them.

Ids such as O26 or M13 are cited from other pages. An id is never reused.

## Open

<a id="o26"></a>
### O26. The spin budget follows the driver

The budget is how long an idle thread of the pool keeps looking for work before it gives way. It is fixed when the pool is
built, so the session builds a new pool on a change of device, rate or buffer size.

The default is 250 µs for the caller and 15 µs for a worker, on a `web-time` monotonic clock.
`ThreadPoolBuilder::new()` takes nothing. A benchmark sets the figures, and they are what is still open.

## The node interface

<a id="o36"></a>
### O36. The declaration is a plain value the graph checks

`Declaration::new()` returns the declaration itself, and each port call and `set_latency` take `&mut self`. There is no
builder and no `build`, as `std::process::Command` has none: its errors surface where it is handed over.

`Declaration::check` finds `TooManyPorts` per kind, then the rate errors. `Graph::add` and the node rig (`NodeRig::new`,
`NodeRig::prepare`) call it on the declaration a node returns, and refuse with `PrepareError::Declaration`. The processor of
a refused declaration is dropped and never run, so an index reaches an `Io` only through a declaration that passed.

`check` is public because the graph crate and the node rig are different crates and both accept declarations from nodes. The
in-place getters are `audio_in_places` and `event_in_places`, since `audio_in_place` and `event_in_place` add a port. See
[D3](../../reference/src/model/node-interface.md#d3), [D49](../../reference/src/model/node-interface.md#d49) and
[R8](../../reference/src/requirements/nodes-wires.md#r8).

<a id="o35"></a>
### O35. Each index is returned as the port is added

Each port call (`audio_input`, `audio_output`, `audio_in_place`, `event_input`, `event_output`, `event_in_place`) returns the
index of the port it added. So a node needs no second pass over its declaration to read its indices, and a relative rate
names the index of an input as the input is added. A node with run-time port counts uses `Ports::indices` and `iter`.

What has to hold is that a processor never gets an index its declaration never built, such as a port past
`MAX_PORTS_PER_KIND` or a position of another node. The check of [O36](#o36) refuses a kind past the bound, so an index
reaches a processor only through a declaration that passed. An index type has no public constructor.

<a id="o33"></a>
### O33. A declaration holds exactly its ports

A declaration keeps a `Vec` of ports per kind, and `Declaration::check` refuses a kind past the bound.

A `ChannelMap` is large (up to `MAX_CHANNELS`, 64, channels), so an inline `ArrayVec` per kind makes a `Declaration`
tens of kilobytes, which a debug build copies at every call until the stack overflows. A boxed `ArrayVec` reserves 64
entries per kind for every node. See [R8](../../reference/src/requirements/nodes-wires.md#r8).

### An audio input can have a label

The code that wires a node has to know which input moves which parameter, and only the node knows it. The node gives the
input a `PortLabel`, a number the graph never reads. Putting the parameter's cell into the declaration is refused, because
the topology holds structure only ([R13](../../reference/src/requirements/nodes-wires.md#r13)).

## Edits and commits

<a id="o31"></a>
### O31. An edit that lowers a rate

A ring made anew for each instance overflows a delay at a commit, and a floor under each source's rate refuses the honest
pushes of a relative node. So the ring is carried across the swap, events carry their plan, and a wire drains. See
[D80](../../reference/src/model/editing.md#d80).

<a id="o21"></a>
### O21. What `Graph::output_latency()` reads

It reads the alignment of the committed plan, at once. A ticket (`Generation`) says when the renderer runs that plan. See
[D78](../../reference/src/graph/commit.md#d78).

<a id="o11"></a>
### O11. A refused node comes back

`Graph::add` hands the node back in every variant of `AddError` ([R97](../../reference/src/graph/edits.md#r97)).

### A removed node's last block

A node that asks gets `Processor::end` once, in one last block of the plan that has it, so it releases what it started over
the wires as they were. Events are what it guarantees, not a fade ([R150](../../reference/src/graph/edits.md#r150)).

### A removed wire's release

A node that asked for a final call releases, over each event wire a commit removes from it, what that wire's receiver
has of it, and over no other. MIDI pairs a Note On with a Note Off of the same sender.

A wire is released by writing to it, so the sinks' other sources and the port's other wires hear nothing
([R152](../../reference/src/graph/edits.md#r152)).

## Building the graph and running it

<a id="o20"></a>
### O20. `Graph::builder()` builds the pool

It uses rayon's default and takes an optional spawn handler. See [D76](../../reference/src/graph/overview.md#d76).

<a id="o32"></a>
### O32. One graph memory

The graph has one growable `tutti_graph_memory::Memory` under one optional limit. See
[D77](../../reference/src/graph/memory-limit.md#d77).

<a id="o27"></a>
### O27. The instance holds resolved tables

The `Instance` holds the flat tables the audio side walks, built once on the control side by `Instance::new`
([D23](../../reference/src/renderer/instance.md#d23)).

### M13. An event capacity is a rate

At most `κ` events leave a port in any `μ` frames. A line holds `κ·(⌈ℓ/μ⌉ + 1)` slots and never drops an event of one state of
an honest source. A new state under the same key starts a new window, and what a full line cannot take is counted. A sum's rate is the sum of its sources' rates and has no ceiling. An over-rate event is refused at the push, returned
(`PushError::Full`) and counted per node ([R138](../../reference/src/requirements/event-rates.md#r138) to
[R141](../../reference/src/requirements/event-rates.md#r141)).

### M14. The library installs no panic hook

A node's panic runs the process's panic hook on the audio thread. The app installs `tutti_rt_panic::install_hook()`, which
records the site inside a guard and does no I/O ([R133](../../reference/src/renderer/panics-logs.md#r133)).

### M15. The caller never writes a block length

`render` takes any number of frames and renders them in blocks of at most `μ` that only its own loop makes
([R32](../../reference/src/renderer/block.md#r32), [R87](../../reference/src/renderer/block.md#r87)).

### Rest at a constant

An idle node may name the value each channel rests at. The renderer fills it in every skipped block, so sums, delays and the
plan are unchanged and nodes downstream are still called ([R151](../../reference/src/requirements/node-contract.md#r151)).

### The wait for another process

A node whose block is made in another process may wait for it, up to a limit the app sets. A miss is silence and is
counted ([R42](../../reference/src/requirements/node-contract.md#r42)). The alternative, taking the block one call
later, keeps the audio thread from waiting.

It also gives a plugin another latency in a server than in process, and one that adds up along a chain.

## Code structure

<a id="o34"></a>
### O34. One strategy, called directly

The compiler's three steps (maximal chains, reduced task edges ranked by b-level, best-fit placement) are plain functions.
No trait, `Strategy` value or argument picks them, since there is one of each. `compile` is a pure function of
`(Topology, Lifetimes, Weights)`, and the crate's public items are `compile`, `draft`, `Weights` and `CompileError`. See
[D66](strategies/policy.md#d66) and [R89](../../reference/src/requirements/compiler.md#r89).

### M2. No `unsafe` outside the pool and the memory

Every crate without `unsafe` carries `#![forbid(unsafe_code)]` ([R22](../../reference/src/requirements/crates.md#r22)).

### Names

The model is `Topology`, the control half is `Graph<F>` and the audio half `Renderer<F>`
([D75](../../reference/src/graph/overview.md#d75)). The in-place port kinds are `AudioInPlace` and `EventInPlace`.

### What the structure makes true by construction

- handles ([R143](../../reference/src/graph/commit.md#r143));
- resolved records and per-participant values ([R148](../../reference/src/renderer/instance.md#r148),
  [R144](../../reference/src/requirements/pool.md#r144));
- plans that count in planes ([R145](../../reference/src/requirements/compiler.md#r145));
- a task graph that is acyclic by construction ([R146](../../reference/src/requirements/compiler.md#r146));
- derived values stored once ([R147](../../reference/src/requirements/verifier.md#r147));
- the ranged `Latency` ([R142](../../reference/src/requirements/timing-lines.md#r142));
- the rate check at the push ([R139](../../reference/src/requirements/event-rates.md#r139)) and relative rates
  ([R138](../../reference/src/requirements/event-rates.md#r138)).

The order of the slot's send stays a convention of the caller ([R117](../../reference/src/graph/commit.md#r117)).

## Retired ids

These ids name questions that have no entry of their own. The answer is in the rule linked.

<a id="o29"></a>
- **O29**, in-place reuse: [D69](../../reference/src/model/boundary-types.md#d69).
<a id="o30"></a>
- **O30**, skipping silent work: [D70](../../reference/src/model/boundary-types.md#d70).
<a id="o18"></a>
- **O18**, a `render` longer than `max_block`: `render` splits any length into blocks
  ([R32](../../reference/src/renderer/block.md#r32)).
<a id="o23"></a>
- **O23**, chain fusion with parallel wires: [D51](../../reference/src/model/tasks.md#d51) counts dataflow edges, so two
  wires from `u` to `v` are two edges and are never contracted.
<a id="o28"></a>
- **O28**, `μ` in the type: a plan holds for any `μ` and `compile` and `verify` take none, so no block can disagree with
  the renderer's ([R145](../../reference/src/requirements/compiler.md#r145)).
<a id="r104-retired"></a>
- **[R104](../../reference/src/graph/memory-limit.md#r104)**, a ceiling on event sums: there is none
  ([D72](../../reference/src/model/delay-lines.md#d72), [R141](../../reference/src/requirements/event-rates.md#r141)).
