# 2.3 Delay lines

<a id="s2-3"></a>

This chapter defines how the graph stores the frames a wire waits. A *delay line* is a ring of the recent output of one
port, and every wire from that port reads it at its own distance.

In the [diamond](diamond.md), the line of node `A` waits 192 frames at a largest block of 128, so its ring holds 320.

<a id="d59"></a>**D59 Delay line.** There is one delay line per source and one delay per length and range of plans needed.
- A **line source** `h` says what the line copies. For a wire it is the wire's source port `p`, written `Source(p)` (an
  output or in-place port).

  For an output `o` with two or more wires it is the output's summed input port `q_o`, written `Output(o)`: the delay is
  applied after the sum, since a delay is linear and time-invariant.

  For an output with one wire it is that wire's source port (that wire's slack is 0, so the wire needs no delay of its
  own). Event lines have only event source ports as line sources.

  `H` is the set of line sources that have a site, ordered by line source so a line is found by binary search.
- The delays needed are the set `Θ = { (h(z), s(z), σ(z)) : z ∈ D } ∪ { (h(r), ℓ(r), σ(r)) : r ∈ Rᵣ }`, where `Rᵣ` is the
  set of draining event wires with a length into a sink the graph has ([D80](editing.md#d80)) and `σ` is the range of plans a wire delivers the
  events of (`GenerationRange`; `()` for audio, which every plan delivers alike); sites with the same source, length and range share one
  delay.
- The length of a line is `ℓ(h) = max { s : (h, s, σ) ∈ Θ }`.
- The **feeder** `f(h)` is the operation that writes the value at `h`: `NodeCall(n)` when `h = Source(p)` with `p` a
  port of node `n`, and `Sum(q_o)` when `h = Output(o)`. It writes the line once per block.

  The feeder is derived from the line source, so the plan records none ([R109](../requirements/timing-lines.md#r109)).
  An event line whose source node the graph no longer has is fed by nothing; the delays of its draining wires read what
  it holds.
- The **stream** `x_h(u)` is the value at `h` at frame number `u`.

  A delay `Delay(h, s)` in a block starting at `φ` writes frame `φ + i` of its value as `x_h(φ + i − s)` for `0 ≤ i <
  ν`; a frame the line never had or no longer has reads as silence (events: no event).

  An event delay `Delay(h, s, σ)` emits only the events fed by a plan in `σ`.

  Every delay comes after its feeder (V2), so the line holds frames `φ … φ + ν − 1` when the delay reads; the delay of a
  draining wire delivers only events earlier plans fed, so it needs only an order with its feeder, before or after.

<a id="d60"></a>**D60 Ring and capacity.** An audio line is a ring of `R(h) = ℓ(h) + μ` frames of the width of its
source; frame `u` is in slot `u mod R(h)`.

The feeder writes `ν ≤ μ` frames before any delay reads and a delay reads back to `φ − ℓ(h)`, a span of `ℓ(h) + ν ≤ ℓ(h) +
μ`; a ring of `ℓ(h)` frames would be one block short.

An event line holds `κ(h) · (⌈ℓ(h)/μ⌉ + 1)` slots, with `κ(h)` the rate of its source and no other cap.

It keeps the events fed during its last `ℓ(h)` frames and the block being fed, a span of at most `ℓ(h) + μ` frames,
which holds at most `κ(h) · ⌈(ℓ(h) + μ)/μ⌉` events because the source emits at most `κ(h)` in any `μ` frames
([D72](delay-lines.md#d72)).

The value of each of its delays has the capacity of the rate of the wire it delays: its source's for a connected wire,
its own for a draining one ([D80](editing.md#d80)), since a delay delivers only the events of its wire's plans.

A delay into an in-place port is then no larger than the port's output. Here `κ(h)` is the larger of its source's rate
and the rates of the draining wires from it ([D80](editing.md#d80)).

The events a line keeps are those of its source and those its draining wires still deliver, which never overlap in time,
so a source within its rate never fills its line, and no event of one state of it is lost on a line
([D72](delay-lines.md#d72)).

<a id="d72"></a>**D72 Rate.** The rate of an event output port `p` is `κ(p)`: at most `κ(p)` events leave `p` in any `μ` consecutive frames.

The bound is for one state of a node. A node given a new state under the same key starts a new window, so `p` and the
line it feeds can get more than `κ(p)` events in `μ` frames. A line can then get more events than it has slots; such an
event is lost and counted in `lost_line_events`.
A node declares it in one of two forms (`OutputRate`):
- **absolute**, `κ ∈ FixedRate`, for a true source;
- **relative**, `b + Σᵢ aᵢ · rate(inputᵢ)` over one or more of the node's own event inputs, with `aᵢ` and `b` counts;
  each input is named once, and a name that is not an event input of the node is refused when the graph checks the
  declaration.

  `EventInPlace` is the relative case `b + 1 × its tied input`, with `b` the events the node may add.

The rate of an input port is the sum of the rates of its sources, and 0 for an input with no wire.

So a sum's rate is the sum of its sources' rates, a delay keeps the rate of its source and a copy keeps the rate of its
input.

One pass over the graph in topological order gives every rate (`Topology::event_rates`); the verifier computes them
again by its own pass and holds the sizes of the draft to them (V1(c), V1(d)). The value of an output, a sum and a delay
has exactly its rate in slots.

The arithmetic is one type, `Rate`, and saturates; a saturated rate is a value too large for memory and is refused by
name ([R140](../requirements/event-rates.md#r140)).

This is two standard models.

**Synchronous dataflow** gives each node a count of tokens produced per firing as a function of the counts consumed, and
sizes every buffer by propagating the counts through the graph; here the firing is one window of `μ` frames and the
function is affine.

**Network calculus** bounds a stream by an arrival curve; a node that outputs `a` events for each event in and `b` more
turns the bound `α` of its input into `a · α + b`, a sum adds the bounds of its sources, and a delay keeps the bound.

The staircase `κ · ⌈t/μ⌉` bounds any span of `t` frames, which gives the line size of [D60](delay-lines.md#d60).

<a id="d73"></a>**D73 Handle.** Everything that outlives an instance is a handle the `Graph` owns: a node's state
(`NodeHandle`), the stores the arenas claim from, the silence buffer, and each audio ring and event list, which the
`Graph`'s `LineStorage` keeps.

`Instance::new`, on the control side, builds an instance holding the handles it keeps, takes a new, larger handle for
what its plan outgrows, and leaves each handle it replaced with the `Graph`, which drops it once nothing else has it.

The swap on the audio thread is then an exchange of one pointer: it moves no state, matches no key and cannot fail
because the `Graph` paired two instances wrongly (an instance is not matched against the one it replaces: it names no
instance identity, no adopt flag and no `Option` node cell).

Every instance that lists a node has the node's handle, and only the running instance calls it
([R27](../graph/commit.md#r27), [R115](../renderer/exclusion.md#r115)). The audio thread never drops a handle
([R143](../graph/commit.md#r143)).
