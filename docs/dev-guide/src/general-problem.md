# The general problem

<a id="s2-0"></a>

This page answers what exactly the compiler is solving. In short: given a graph of audio nodes, choose an order in which
threads may run it and a place in memory for every intermediate signal, so that a block is finished early and little memory
is used.

Read it before you propose another strategy. The [diamond](../../reference/src/model/diamond.md) is a small instance: the
compiler must see that its two paths may run at once, and that they then cannot share memory.

This section states the problem the engine solves as a formal optimization problem: definitions, the instance, the
feasible solutions and the objective.

It then names the subproblems and every simplification the design makes, each as a restriction of the solution space, so
a later design can lift one at a time and say which requirements change.

A constraint belongs to the problem and binds every solution; a simplification narrows the solutions this design
searches. Results marked *(lit.)* are cited from the literature and are informative.

## Definitions

<a id="definition-1"></a>**Definition 1 (node graph).** `G = (V, A)` is a finite DAG with `V = N ⊎ O`, the nodes and the
outputs, and an arc `(u, v) ∈ A` for each wire (ports are kept in [2.1](../../reference/src/model/graph.md#s2-1); timing
needs only the vertices).

`λ : V → ℕ` is the latency, with `λ(o) = 0` for an output `o ∈ O`.

<a id="definition-2"></a>**Definition 2 (arrival and alignment).** The arrival `α : V → ℕ` is the longest-path potential
`α(v) = max_{(u,v) ∈ A} (α(u) + λ(u))`, and `0` for a vertex with no arc in. The alignment is `A* = max_{o ∈ O} α(o)`.

The delay of an arc is `d(u, v) = α(v) − α(u) − λ(u)` for `v ∈ N`, and `A* − α(u) − λ(u)` for `v ∈ O`. Every delay is
non-negative, and every path into a vertex then has the same total latency.

<a id="definition-3"></a>**Definition 3 (program).**

Lowering `(G, d)` gives a finite set `Θ` of operations, a finite set `X` of values, a writer `wr : X → Θ`, readers `rd :
X → 2^Θ`, a size `s : X → ℕ` in planes (audio) or slots (events), and delay lines `Λ` with a ring size `r : Λ → ℕ` (the
renderer's: `ℓ + μ` frames for audio).

The dataflow graph is `D = (Θ, E)` with `E = {(wr(x), θ) : x ∈ X, θ ∈ rd(x)} ∪ {(feeder(ℓ), delay) : ℓ ∈ Λ, delay a
delay of ℓ}`. `D` is a DAG (V2).

`w : Θ → ℝ_{>0}` is the true cost of each operation. It is unknown; the compiler sees an estimate `ŵ`. `W = Σ_θ w(θ)` is
the total work.

<a id="definition-4"></a>**Definition 4 (plan).** A plan is a triple `(≺, β, ρ)`: a strict partial order `≺` on `Θ`, an offset
`β : X → ℕ` for each value in one region of memory, and a ring `ρ(ℓ)` for each line. `L(≺)` is the weight of the
heaviest chain of `≺` under `w`: the critical path of the plan.

<a id="definition-5"></a>**Definition 5 (value order and conflict graph).** For values `x ≠ y`, write `x ⊲_≺ y` when the
memory of `x` is free before `y` is written: `wr(x) ≺ wr(y)` and `θ ≺ wr(y)` for every `θ ∈ rd(x)`.

`⊲_≺` is a strict partial order on `X` (transitive: the readers of `x` precede `wr(y)`, which precedes `wr(z)`). The
**conflict graph** `H_≺ = (X, {{x, y} : x and y are incomparable under ⊲_≺})` is its incomparability graph, so a
cocomparability graph.

<a id="definition-6"></a>**Definition 6 (schedule).**

For `P` processors, a schedule consistent with `≺` is a pair `(π, τ)`, with `π : Θ → [1, P]` and start times `τ : Θ →
ℝ_{≥0}`, such that `θ ≺ θ′` implies `τ(θ) + w(θ) ≤ τ(θ′)`, and operations on one processor do not overlap.

Its makespan is `C_max = max_θ (τ(θ) + w(θ))`. A schedule is **greedy** when no processor is idle while an operation all
of whose predecessors have finished waits.

## The problem

**PLAN.**

*Instance.* `(G, λ, s, ŵ)`: the node graph and its latencies, the sizes in planes and slots, and the estimated costs.
`μ` and the memory limits are not part of the instance: a plan holds for any `μ`
([R145](../../reference/src/requirements/compiler.md#r145)), and the limits are the `Graph`'s (C6).

`P` and `w` are not part of the instance: the number of participants in a block is unknown in advance and any of them
may be descheduled, and the true costs vary from block to block.

A plan must therefore be correct for **every** `P` and **every** schedule consistent with `≺`.

*Feasible solutions.* A plan `(≺, β, ρ)` that satisfies:

- <a id="c1"></a>**C1 Alignment.** The delays are those of Definition 2. They are forced (G1, V4).
- <a id="c2"></a>**C2 Determinism.** For every `P` and every schedule consistent with `≺`, every block's output is the
  same, bit for bit ([R33](../../reference/src/renderer/determinism.md#r33)).

  Given C3, it suffices that each operation is a deterministic function of the values it reads, and that each `Sum` is
  one operation that folds its inputs left to right in an order fixed by `G`
  ([R12](../../reference/src/requirements/nodes-wires.md#r12)).

  Floating-point addition is not associative, so no reduction tree whose shape depends on the schedule is allowed.
- <a id="c3"></a>**C3 Race freedom.** `E ⊆ ≺`, and every edge `{x, y}` of `H_≺` has disjoint memory:
  `[β(x), β(x) + s(x)) ∩ [β(y), β(y) + s(y)) = ∅`. Equivalently, values whose memory overlaps are ordered by `⊲_≺`.
- <a id="c4"></a>**C4 Bounded execution.** The executor runs a block in `O(|Θ| + |cover(≺)|)` steps, where `cover(≺)` is
  the covering relation of `≺` (its transitive reduction). It allocates nothing, and its per-block state has a size
  fixed when the plan is built ([4.7](../../reference/src/requirements/audio-thread.md#s4-7)).

  A participant that waits for an operation a descheduled participant has begun waits a bounded time only when every
  participant runs at the priority of the audio thread ([R1](../../reference/src/introduction/minimality.md#r1),
  [R34](../../reference/src/requirements/audio-thread.md#r34)).

  Every `≺` that is not a chain has this wait; the plan decides only how often it can occur.
- <a id="c5"></a>**C5 Single assignment.** `wr` is a function: each value has exactly one writer per block, which writes all of it,
  every frame of an audio value ([R116](../../reference/src/renderer/nan-fill.md#r116)).
- <a id="c6"></a>**C6 Limits (the `Graph`'s).** The values, delay lines and event lists of the graph take at most `B` bytes ([5.2](../../reference/src/graph/memory-limit.md#s5-2), [R102](../../reference/src/graph/memory-limit.md#r102)). That depends on `μ`, which no plan holds, so the `Graph` checks it and no plan is judged by it.
- <a id="c7"></a>**C7 Continuity.** For consecutive plans `p` and `p′`, every line of `p′` whose source exists in `p` keeps the
  contents of its ring ([2.10](../../reference/src/model/editing.md#s2-10)).

*Objective.* `C_max` cannot be minimized directly, because `P` and `w` are unknown. Two bounds make the plan's part of
it exact. Every schedule consistent with `≺` has `C_max ≥ max(W / P, L(≺))`.

Every greedy schedule has `C_max ≤ W / P + (1 − 1/P) · L(≺)` *(lit.: Graham, 1969)*. `W` is fixed by `G`, so the plan
controls the makespan through `L(≺)` alone. The objectives are:

- <a id="o1"></a>**O1** minimize the critical path `L(≺)`;
- <a id="o2"></a>**O2** minimize the memory `M(β) = max_{x ∈ X} (β(x) + s(x))`;
- <a id="o3"></a>**O3** compute the plan in time near-linear in `|Θ| + |E|`, since it runs on every commit.

O1 and O2 conflict. The order `≺ = E⁺`, the transitive closure of the data edges, minimizes `L(≺)`, but leaves the most
values incomparable, so `H_≺` is densest and `M` largest.

Adding pairs to `≺` (**storage edges**: every reader of `x` before the writer of `y`) removes edges from `H_≺` and
lowers `M`, but can lengthen the critical path. PLAN is the bicriteria problem over the Pareto set of `(L(≺), M(β))`.

This is the phase-ordering problem of register allocation and instruction scheduling.

**Complexity.**
- <a id="t-a"></a>**T-a** *(lit.)* Minimizing `C_max` for given `w` and `P` is `P | prec | C_max`, NP-hard (Ullman, 1975).
- <a id="t-b"></a>**T-b** *(lit.)* With `≺` fixed and sizes arbitrary, minimizing `M(β)` is dynamic storage allocation on `H_≺`.
  It is NP-hard already on interval graphs, which are cocomparability graphs (Garey and Johnson).
- <a id="t-c"></a>**T-c** With `≺` fixed and all sizes equal, the fewest buffers is the chromatic number of `H_≺`.

  A colour class of an incomparability graph is a chain of `⊲_≺`, so the fewest buffers is the smallest chain cover of
  `(X, ⊲_≺)`, which by Dilworth's theorem equals its largest antichain: the most values that may be live together.

  It is computed in polynomial time by bipartite matching. **Equal-size reuse is optimal in polynomial time for any `≺`,
  with or without stages.**
- <a id="t-d"></a>**T-d** *(lit.)* Choosing storage edges to minimize `L(≺)` under `M ≤ k` is NP-hard (register saturation, Touati).

## The subproblems

PLAN splits into six subproblems; each is listed with the part of the plan it fixes.

- <a id="g1"></a>**G1 Alignment** fixes `d`. Longest path in a DAG: exact and linear ([2.2](../../reference/src/model/timing.md#s2-2)). No simplification.
- <a id="g2"></a>**G2 Lowering** fixes `Θ, X, wr, rd, s, Λ`. Forced by `(G, d)` (V5). Nothing to choose.
- <a id="g3"></a>**G3 Order** fixes `≺ ⊇ E`, and the executor that turns `≺` into a schedule for the actual `P` and `w`. Objective
  O1, under C2 and C4.
- <a id="g4"></a>**G4 Storage** fixes `β` given `≺`: colouring of `H_≺` with sizes (T-b, T-c). Objective O2, under C3.
- **G3 × G4** is the coupling: storage edges are pairs added to `≺` for the sake of `β`. The Pareto set of O1 and O2.
- <a id="g5"></a>**G5 Granularity** fixes a partition of `Θ` into **tasks**, chains of `≺` that one participant executes without
  synchronizing. It trades the cost of synchronizing per edge of `cover(≺)` against parallelism: DAG clustering
  *(lit.: linear clustering, Sarkar, DSC)*.
- <a id="g6"></a>**G6 Repetition.** `≺` is executed once per block. In general, blocks `k` and `k + 1` could overlap (modulo
  scheduling), and operations whose inputs are silent could be skipped (a conditional DAG).
