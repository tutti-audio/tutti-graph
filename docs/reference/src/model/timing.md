# 2.2 The timing

<a id="s2-2"></a>

This chapter answers when a sound reaches each node, and how long a wire has to wait. A node with *latency* gives out its
input that many frames late, so a shorter path beside it is delayed to match.

In the [diamond](diamond.md), one path into the mixer takes 64 frames and the other 256. The shorter one waits 192.

<a id="d27"></a>**D27 Latency.** `λ(n)`, `tutti_units::Latency`, range-checked to at most 2^32 − 1 frames ([R142](../requirements/timing-lines.md#r142)): processing delay only.
Musical delay is not latency; `λ(output) = 0`.

<a id="d29"></a>**D29 Arrival.** The longest path over latencies: `a(n) = 0` if `n` has no in-wire, else
`a(n) = max { a(u) + λ(u) : u → n }`. Audio and event wires count together. The sums are in `u64`: a path of fewer than 2^32
nodes sums below 2^64, so no sum overflows ([R142](../requirements/timing-lines.md#r142)).

<a id="d57"></a>**D57 Timing.** The public value `Topology::timing()` holds the arrivals `a`, the alignment `A` and a
private copy of `λ`, so that slack can be computed from the value alone. `A = max { a(o) : o ∈ O }`, and `A = 0` when `O =
∅`.

Every output is delayed to `A`, so all outputs are in step ([R75](../requirements/timing-lines.md#r75)). A later edit of
the graph leaves a `Timing` as it was.

<a id="d58"></a>**D58 Slack and delay site.** For a wire `e = (p, q)` from node `u` to node `v`, `s(e) = a(v) − a(u) −
λ(u) ≥ 0`; for an output `s(o) = A − a(o) ≥ 0`.

A **delay site** is a wire or an output with positive slack, the output only if it has a wire: `D = { e ∈ E : s(e) > 0 }
⊔ { o ∈ O : s(o) > 0 and o has a wire }`.

A delay of `s(z)` frames is needed at each `z ∈ D` and nowhere else. Removing a wire lowers arrivals and can raise slack
elsewhere, so slack is not monotone under removal; [R103](../graph/memory-limit.md#r103) depends on this.

**No latency budget.** No latency or arrival is refused by its size: each `λ(n)` is at most 2^32 − 1 by its type and a path
sums in `u64` ([R142](../requirements/timing-lines.md#r142)). A long arrival makes long delay lines, and the memory limit refuses what memory cannot take ([R102](../graph/memory-limit.md#r102), [R103](../graph/memory-limit.md#r103)).
