# 7.0 Solving policy and strategies

<a id="s7-0"></a>

<a id="d64"></a>**D64 Lexicographic objective.** Of the objectives of [2.0](../general-problem.md#s2-0), O1 (the critical path `L(≺)`) strictly precedes O2 (the
memory `M(β)`). A plan never trades critical path for memory: a storage edge `(a, b)` is admissible only if
`top(a) + ŵ(a) + bottom(b) ≤ L(D)`. Here `top(a)` is the heaviest path from a root to `a` (excluding `a`), and
`bottom(b)` the heaviest path from `b` to a sink (including `b`), both under `ŵ`. O1 is then optimal by
construction, `L(≺) = L(D)`, and only O2 is approximate.

<a id="d65"></a>**D65 Gap certificates.** A heuristic answer is reported with the lower bound it is measured against:
- **Makespan:** each block's time against `max(W/P, L)`;
- **Memory:** each arena's size against the heaviest antichain of `⊲`, the bytes that must be live at once.

The **gap** `(result − bound) / bound` is a proven upper limit on what the heuristic loses, with no need for the
optimum.

**R121.** Exact solvers (ILP, CP-SAT) shall never run in a commit or on the audio thread. They run offline, on the
board's small instances, and their optima are stored as data.

## 7.1 Strategies

<a id="d66"></a>**D66 Strategy.** Each subproblem of [2.0](../general-problem.md#s2-0) that admits a choice (G3 order and priority, G4 placement, G5 clustering)
is a trait in `tutti-graph-plan`. A strategy is a value passed to `compile` and `draft`, with one default. The
verifier checks the plan of every strategy, so a strategy can only score worse, never render wrong. This mirrors
LLVM's interchangeable register allocators behind one machine verifier.

**R122.** The design that a strategy replaces is kept as a strategy (the **baseline**) for as long as the board
compares against it. The baseline is stage layering with left-edge colouring by exact size class.

**R123.** A strategy becomes the default only when the board shows it regresses no family past its threshold and
improves the family it targets. The decision and the board's figures are recorded in the design log.
