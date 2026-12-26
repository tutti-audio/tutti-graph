# 6.2 The instance

<a id="s6-2"></a>

This page describes the `Instance`: a plan together with all the memory and state the audio thread needs to run it. It is
built on your thread, so that the audio thread only walks it.

<a id="d23"></a>**D23 Instance.** The renderer's whole running state, built on the control side by `Instance::new(plan, control, nodes, lines, memory,
generation) -> Result<Instance, BuildError>` from a `Plan`, the `Control` it is sent through (whose renderer's
`RenderConfig` sets its blocks, and which refuses an instance built for another largest block), the node handles, the
`Graph`'s `LineStorage` and its `Memory` ([D73](../model/delay-lines.md#d73)).

It checks every node's state and makes every rate ring before it takes any memory, so a refusal takes nothing
([R149](failure.md#r149)).

It holds:

- the plan;
- the pool's `Schedule`, built once from the task graph;
- `tasks`, each task's operations as operation records (`ResolvedCall` for a node call) in order, which `Instance::new`
  resolved from the plan and checked once ([R148](instance.md#r148));
- per signal a `SharedBuffer` of the graph's memory, borrowed by ranges at the plan's offsets (the audio arena of `F`, in
  planes times `μ`; the event arena of slots with a count per value), and the silence buffer beside them;
- the state of each value ([D70](../model/boundary-types.md#d70));
- the delay lines by line source;
- the rate ring of each event port ([R139](../requirements/event-rates.md#r139)), carried from the instance it replaces at
  adoption ([D80](../model/editing.md#d80));
- the resolved port slots, the feeds and the outputs.

A `NodeCall` record holds value ids resolved to ranges and handles once, so a block reads no id table and no lookup on
the audio path can fail. `Instance::new` is the renderer's constructor; the verifier never reads the tables.

<a id="d55"></a>**D55 Metrics.** `NodeMetrics`, one per node, shared between the node's state and its entry in the
`Graph`: the node's timing gauge (`last_call_time`), its `has_panicked` flag, set by the node's first panic
([R52](failure.md#r52)), its `idle_breaches` count ([D70](../model/boundary-types.md#d70)) and its `refused_events`
count ([R139](../requirements/event-rates.md#r139)).

`Metrics` is the renderer's: `frames_rendered`, `running_generation`, the calls skipped while idle (`skipped_calls`) and
the events a delay line lost (`lost_line_events`, [D70](../model/boundary-types.md#d70)); the log losses are the
`LogDrain`'s ([R131](panics-logs.md#r131)). Each reading is written on the audio side and read on the control side with
no wait.

<a id="r148"></a>**R148.** `Instance::new` shall resolve the verified plan into one operation record for each operation, on the control side: the
ranges of its values in the arenas, the handles of its node, rings and lists, the rate rings and the positions of its
log slots, each checked once against the plan.

The audio path walks the records and has no lookup that can fail: no id table, no `Option` to unwrap, no silent fallback
for a state that cannot happen, and no skip of a node whose cell is busy (a busy cell is a panic by name,
[R115](exclusion.md#r115)).

*Test:* none; by construction (the records are resolved in `Instance::new`; every render test walks them).
