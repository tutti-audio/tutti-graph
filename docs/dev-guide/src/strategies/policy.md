# 7.0 Solving policy and strategies

<a id="s7-0"></a>

This chapter answers how the compiler chooses among correct plans, and how a change of that choice is judged.

A *strategy* is a way of making the three choices: the tasks, their order and the memory offsets. The compiler has one, the
*dataflow* strategy: run each task as soon as what it reads is ready.

<a id="d64"></a>**D64 Lexicographic objective.** Of the objectives of [2.0](../general-problem.md#s2-0), O1 (the
critical path `L(≺)`) strictly precedes O2 (the memory `M(β)`). A plan never trades critical path for memory: a storage
edge `(a, b)` is admissible only if `top(a) + ŵ(a) + bottom(b) ≤ L(D)`.

Here `top(a)` is the heaviest path from a root to `a` (excluding `a`), and `bottom(b)` the heaviest path from `b` to a
sink (including `b`), both under `ŵ`. O1 is then optimal by construction, `L(≺) = L(D)`, and only O2 is approximate.

<a id="d65"></a>**D65 Gap certificates.** A heuristic answer is reported with the lower bound it is measured against:
- **Makespan:** each block's time against `max(W/P, L)`;
- **Memory:** each arena's size against the heaviest antichain of `⊲`, the bytes that must be live at once.

The **gap** `(result − bound) / bound` is a proven upper limit on what the heuristic loses, with no need for the
optimum.

**R121.** Exact solvers (ILP, CP-SAT) shall never run in a commit or on the audio thread. They run offline, on the
board's small instances, and their optima are stored as data.

## 7.1 Strategies

<a id="d66"></a>**D66 One strategy.** The compiler has one strategy for the subproblems of
[2.0](../general-problem.md#s2-0) that admit a choice: maximal chains (G5), the reduced task edges ranked by b-level
(G3) and best-fit placement (G4).

Its steps are plain functions of `tutti-graph-plan` that `compile` and `draft` call in turn; no trait, value or argument
picks them. The verifier checks every plan whatever made it, so a different compiler could only score worse, never
render wrong.

This mirrors LLVM's machine verifier, which checks every register allocator's output.

**R122.** Stage layering with left-edge colouring by exact size class is not in the compiler. It is the board's **baseline**: its figures are recorded in [7.3](measurements.md#s7-3), and the board
measures any change of strategy against them.

**R123.** A change of the compiler's strategy lands only when the board shows it regresses no family past its threshold
and improves the family it targets. The decision and the board's figures are recorded in the design log.
