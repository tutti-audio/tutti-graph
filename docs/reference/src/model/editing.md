# 2.10 Editing: what carries over

<a id="s2-10"></a>

This chapter answers what survives an edit of a playing graph: each node's state, and the sound and events still on their
way along a wire.

In the [diamond](diamond.md), removing the slow path's node keeps the state of the others, and the delay the mixer's other
input needed goes away with the next plan.

An edit changes `G`; the compiler makes a new plan and the `Graph` builds a new instance from it
([D73](delay-lines.md#d73)). The instance starts at a block boundary at frame number `φ_0`.

Two things carry over: **node state** by node key (a node with the same key keeps its processor state, a node that is
gone loses it, a new node starts new), and **delay contents** by line source ([R107](../renderer/delay-lines.md#r107)).

The wanted graph is the `Graph`'s record; the applied plan is the one the audio side executes.

<a id="d80"></a>**D80 A wire outlives its plan.** The rate `κ` bounds the events of a port in any `μ` consecutive frames ([D72](delay-lines.md#d72)), and a
window, a delay line and the nodes after a wire all span a swap of instances. Four rules carry the bound and the events
across a commit:

- *The ring is carried.* Each event output and in-place event port has a ring of the frames of its last events
  ([R139](../requirements/event-rates.md#r139)) with a capacity of its rate.

  When the renderer adopts an instance, it copies into each port's ring the newest frames the same port of the instance
  it replaces kept, as many as the ring holds (a frame a whole window old can never refuse an event, so keeping it is
  harmless); a port of a node the old instance did not have (matched by the node's handle, not its key) starts empty.

  The copy allocates nothing. A ring made empty at each swap lets a source emit `κ` events on each side of it inside one
  window, and a delay whose window straddles the swap receives `2κ` into `κ` slots, with no rate changed at all.
- *An event carries its plan.* Each event a line keeps is stamped with the generation of the plan that fed it. A
  connected event wire delivers the events of the plans from the first that included it
  (`GenerationRange::starting_at`), kept across commits while the wire is unchanged.

  So a wire connected to a line that holds older events never delivers them, and a wire whose length changes delivers no
  event twice and skips none.
- *A wire drains.* A wire leaves the plans when it is disconnected, when its length changes, or when one of its nodes is
  removed (a node removed and added again under its key is another node).

  It then becomes a `DrainingWire`: it delivers, at its old length, the events of the plans that included it, and its
  sink counts its rate, its source's rate in its last plan.

  A sink's rate is the sum of its wires' sources' rates and of its draining wires' rates; a source's rate is what its
  node states over its sinks, and it is the push limit (`Plan::event_rate`).

  A line is sized from the larger of its source's rate and its draining wires' rates. `compile` and `Plan::verify` take
  `Lifetimes`, the first plan of each connected event wire and the draining wires, and the verifier derives the same
  delays, sums and sizes from them.

  A draining wire ends at `s + L + ℓ + D + μ`, with `s` the frames rendered when the graph first sees the plan without
  it adopted (never before the adoption), `L` its sink's latency, `ℓ` its length, `D` the longest path after the sink of
  event-wire lengths and node latencies, taken over every plan since and never shortened, and `μ` the largest block; the
  first commit of an edit at or after its end drops it.

  A draining wire whose sink is removed is dropped at once: nothing reads it. One of length 0 only counts its rate.
- *A list hands down what is delivered.*

  A line's list is kept while it holds what the plan needs and grown otherwise; a grown list takes from the one it
  replaces only the events a delay of the new plan delivers, when the renderer adopts the instance and before any task
  runs, so a draining wire's delay that runs before its line's feed reads them from the first block.
