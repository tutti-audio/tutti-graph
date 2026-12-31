# 2.8 The five checks

<a id="s2-8"></a>

This chapter lists what `Plan::verify` checks before a compiled graph may run. Open it when a commit returns a
`VerifyError`, which is always a bug in the compiler.

In the [diamond](diamond.md), a draft that gave `a3` and `a4` the same memory would be refused by V3: the sum reads one while
it writes the other.

`verify` runs them in this order and the first to fail is the error. It reads `G` for declarations, keys and wires,
computes its own timing, rates and lowering, and shares no code with the compiler ([R26](../requirements/verifier.md#r26)). It takes no `μ` and no memory limit:
a plan holds for any `μ`, and the limits are the `Graph`'s ([D62](limits.md#d62)).

- <a id="v1"></a>**V1, form.**

  - (a) every id is in range and `wr` is total: each value has exactly one writer;
  - (b) `NodeCall` is a bijection `V → {NodeCall operations}` and `val` has one entry per `o ∈ O`;
  - (c) each `NodeCall(n)` has the declared ports, `size(x_p)` is the declared size of `p` (an event output: its rate,
    which the verifier derives on its own, [D72](delay-lines.md#d72)), and each binding is `Value(x)` with `size(x)` the
    width of its port or `Silence(width)` with `width = |ω(q)|`; likewise for outputs;
  - (d) each `Sum` agrees with its size rule (audio: the common width; event: the sum of the input rates);
  - (e) each `Delay(h, s)` names a line of the derived table ([D74](plan.md#d74)), has `s ≤ ℓ(h)`, writes a value of the
    line's size, and no two `Delay` operations share `(h, s)`;
  - (f) the line of an `Output` source has a `Sum` for the output's port;
  - (g) the in-place values of each `NodeCall` match its declared in-place ports, tied values have one size and one
    offset, and each `Copy` reads the value it names;
  - (h) no two `Sum` operations of one signal are for one port;
  - (i) every task has an operation, every task's head is a vertex of `G` and no two tasks share one (the tasks
    partition the operations by their construction; the successor table, the required counts and the priorities are made
    together by `TaskGraph::build`, so there is nothing to compare, [R146](../requirements/compiler.md#r146));
  - (j) each arena has one offset per value of its signal, and every occupant's range lies inside its arena.
- <a id="v2"></a>**V2, order.** For all `x` and `θ ∈ rd(x)`: `wr(x) ≺ θ`. Each delay comes after the feeder of its line.

  The input of an in-place port's tie is consumed: every other reader of it comes before the tying operation, and it is
  not a graph output's value or a delay line's feeder value. The task graph is acyclic by construction, so no check of a
  cycle remains.
- <a id="v3"></a>**V3, storage.** Two occupants whose ranges overlap are ordered by `⊲`. The width of the silence buffer is derived ([D74](plan.md#d74)), not checked.
- <a id="v4"></a>**V4, timing.** The verifier derives the timing from `G` ([D74](plan.md#d74)) and holds the draft's
  delays to it: the set `{ (h, s_d) }` of the draft's delays equals `Θ`, each element once, so no delay is missing, none
  is extra and none is twice.

  The arrivals, the alignment and the lengths of the lines are the derived ones, with nothing in the draft to compare
  them with.
- <a id="v5"></a>**V5, the program is the graph's lowering.**

  Every `NodeCall` input, sum, delay and output reads exactly what the graph's wires determine:

  - (i) for every node and input port `q`, the binding of `q` in `NodeCall(n)` is `bind(q)`, looking through a `Copy`;
  - (ii) for every output, the draft's `val(o)` is the `val(o)` of [2.4](program.md#s2-4);
  - (iii) every port with `k(q) ≥ 2` has a `Sum` that records `q`, its inputs are `(ρ(e_1), …, ρ(e_k))` in the order of
    `src(q)`, and wherever `q` is read the value read is that sum's output;
  - (iv) every output `o` with `s(o) > 0` and `k(q_o) ≥ 1` has a `Sum` that records `q_o`, its inputs are those of
    (iii), and the feeder of the line of `o` is that sum.

  A sum for any other port is refused. An event port with draining wires reads their delays too, summed
  after its connected values ([D80](editing.md#d80)). V5 is one backward walk from each read, `O(|V| + |O| + |E|)`.

Reachability between tasks is computed once, with one bitset per task, in `O(T²/64)` words for `T` tasks. The error
of each check is a `VerifyError` variant that names the values, operations or tasks involved ([3.3](../../../dev-guide/src/crates/errors.md#s3-3)).

What the checks prove: the draft is safe to execute in any order its task graph allows, at any number of participants,
has the right timing, is the lowering of `G`, and has a `Sum` for each summed port.

What they do not prove: that chains are maximal, that the task edges are reduced, that the priorities are b-levels, that
the placement uses the least memory, or that a shared delay is at the end of its feeder's task.

Those are the compiler's, its tests cover them (8), and the board measures them
([7.2](../../../dev-guide/src/strategies/board.md#s7-2)).

A plan holds for any `μ`, so no check names one: the audio ring `ℓ + μ` and the event line `κ · (⌈ℓ/μ⌉ + 1)` are derived
by the renderer from the plan's line table and its own `μ` ([R145](../requirements/compiler.md#r145)).
