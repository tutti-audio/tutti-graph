# The simplifications this design makes

<a id="s2-0s"></a>

This page answers what the design leaves on the table. Each simplification narrows the plans the compiler looks at, in
exchange for something easier to compute or check.

It first lists the restrictions of the stage design, which runs the compiler's tasks level by level, and then says which
of them the compiler lifts. Start at "Status in the dataflow strategy" to see where things stand.

Each is a restriction of the feasible plans the stage design searches:

- **S1 Level order.** There is a layering `ℓ : tasks → [0, m)` such that `θ ≺ θ′` if and only if
  `ℓ(t(θ)) < ℓ(t(θ′))`, or `θ` precedes `θ′` in one task. Then `L(≺) = Σ_k max_{t ∈ Z_k} w(t)`, a sum of the stage
  maxima, which can be far above `L(E⁺)`.
- **S2 No chosen storage edges.** `≺` is fixed by S1 alone, and `β` is chosen after it. Every reuse rides on the
  level order.
- **S3 Layering by edges.** `ℓ` is the longest-path layer of the task graph counted in edges. `ŵ` orders only the
  tasks within a stage.
- **S4 Lifetimes in stages.** Under S1, `x ⊲ y` reduces to `max ℓ(rd(x)) < ℓ(wr(y))`, so `⊲` is an interval order
  and `H` an interval graph. Positions within a task are ignored, so `H` has more edges than `H_≺` needs.
- **S5 Tasks by shape.** The tasks are the maximal chains of `D` whose inner vertices have one edge in and one edge
  out ([D51](../../reference/src/model/tasks.md#d51)), independent of `ŵ`.
- **S6 Size classes.** `β(x)` and `β(y)` can coincide only if `s(x) = s(y)`. Memory is a set of pools of equal
  slots, so T-c applies within each pool and T-b is avoided.
- **S7 One block at a time, all of it.** `≺` is executed whole and alone in each block.
- **S8 Point costs.** `ŵ` is taken as `w`. Communication and cache costs are left out: no affinity of an operation to
  a participant.
- **S9 Lines outside `X`.** Delay lines persist across blocks, so they are not values. In a general planner they
  would be values with an unbounded lifetime.

**Status in the dataflow strategy.** S1 to S9 describe the stage design, which is the board's **baseline**,
not compiled (R122). The dataflow strategy lifts five of them, and part of S7:

| | Dataflow | Where |
|---|---|---|
| S1 | Lifted: no stages. Execution follows the task graph, through dependency counters. | 2.5, [4.5](../../reference/src/requirements/pool.md#s4-5) |
| S2 | Lifted as reuse along `⊲`: no storage edge is added, so `L(≺) = L(D)`. Zero-slack storage edges ([D64](strategies/policy.md#d64)) are the first challenger. | 2.6, 7 |
| S3 | Lifted: the priority is the b-level under the weights. | [D52](../../reference/src/model/tasks.md#d52) |
| S4 | Lifted: lifetimes by `⊲`, through reachability and position within a task. | [D53](../../reference/src/model/storage.md#d53) |
| S5 | Kept: maximal chains. | [D51](../../reference/src/model/tasks.md#d51) |
| S6 | Lifted: one arena per signal, packed by best fit (audio, and events by [D71](../../reference/src/model/boundary-types.md#d71)). | [D19](../../reference/src/model/storage.md#d19), [D54](../../reference/src/model/storage.md#d54) |
| S7 | Half lifted: silent work is skipped ([D70](../../reference/src/model/boundary-types.md#d70)). Blocks still never overlap. | [D70](../../reference/src/model/boundary-types.md#d70) |
| S8 | Kept. | |
| S9 | Kept. | |

The table below gives, for each simplification, why the stage design chose it, what it costs, and which
requirements change if it is lifted.

| ID | Restricts | This design | Why | Cost | Lifting it changes |
|---|---|---|---|---|---|
| <a id="s1"></a>**S1** | G3 | **Level-synchronous execution.** Every task of stage `k` finishes before any task of stage `k + 1` starts ([D14](../../reference/src/model/tasks.md#d14)): a complete ordering between neighbouring levels, far more than `E` needs. | One barrier per stage; each check reduces to comparing stage numbers. | No Graham bound. The makespan is about the sum, over stages, of each stage's slowest work, so one long task stalls unrelated chains. `m` barriers per block. | An executor driven by `D′` alone: dependency counting (greedy list scheduling), or a static per-participant schedule. [D14](../../reference/src/model/tasks.md#d14), V2, [R30](../../reference/src/requirements/compiler.md#r30), [4.5](../../reference/src/requirements/pool.md#s4-5) and 6.3. |
| <a id="s2"></a>**S2** | G4 | **Storage edges implied by levels.** Two values share a buffer only if their stage intervals do not meet ([2.6](../../reference/src/model/storage.md#s2-6)), so every reuse relies on the barriers of S1; no storage edge is chosen. | Lifetimes become intervals of one total order, which colour optimally (left-edge). | A reuse that a data path already makes safe goes unrecognized unless stages also separate the values. Reuse cannot be traded against parallelism. | Explicit `E_s`, chosen first along existing paths (adding no ordering), then only where the critical path does not grow. V2 and V3 merge into: `D′` is acyclic, and the values of each buffer form a chain in `D′`. |
| <a id="s3"></a>**S3** | G3 | **Layering by edges, not cost.** The stage of a task is its longest-path layer counted in edges ([D52](../../reference/src/model/tasks.md#d52)). Weights only order the tasks within a stage ([R64](../../reference/src/requirements/compiler.md#r64)). | The fewest stages, independent of measurement noise. | A cheap and an expensive task are placed alike. The weights never move work to a better position. | Cost-aware priorities (critical path by weight, HEFT-like) for whichever executor replaces S1. [R64](../../reference/src/requirements/compiler.md#r64). |
| <a id="s4"></a>**S4** | G4 | **Lifetimes in whole stages.** A value lives from its writer's stage to its last reader's stage. Within one task, a value written and last read early still conflicts with every other value of that stage. | It matches S1, and the checks stay comparisons of stage numbers. | Buffers that a finer lifetime would save. | Lifetimes by `D′`-reachability, or by position within a task. 2.6 and V3. |
| <a id="s5"></a>**S5** | G5 | **Maximal chains as tasks.** A task is a maximal chain of vertices with one edge out and one edge in ([D51](../../reference/src/model/tasks.md#d51)), a rule on the graph's shape alone. | No cost model is needed, and a chain never synchronizes inside. | Tiny tasks pay the cost of synchronization. A long chain can never be split, so it can bound the critical path. | Clustering against measured costs. [D51](../../reference/src/model/tasks.md#d51) and [R113](../../reference/src/requirements/compiler.md#r113). |
| <a id="s6"></a>**S6** | G4 | **Exact size classes.** Values of different sizes never share a buffer. | The buffers are typed views of one size. | More buffers when channel counts or capacities vary. | Offsets in one arena with size-compatible placement. 2.6. |
| <a id="s7"></a>**S7** | G6 | **No overlap of blocks, no skipping.** Every block executes all of `D`, alone. | Pipelining adds a block of latency, wrong for live input. Skipping needs a silence protocol between nodes. | Work spent on silent parts of the graph. | Skipping by a declared silence state per value (a conditional DAG); pipelining only as an opt-in for offline rendering. |
| <a id="s8"></a>**S8** | G3 | **A deterministic cost per operation.** The weights are measured call times, treated as fixed. Communication and cache costs are ignored: no operation has an affinity to a participant. | The weights only order work, so their errors cost speed, never correctness. | Ordering by stale or noisy costs. Values that move between cores. | Variance-aware priorities, and affinity (a chain continuing on the participant that wrote its input). |
| <a id="s9"></a>**S9** | G1, G4 | **Delay lines outside the colouring.** Each line is a ring owned by the instance and found by its source ([2.3](../../reference/src/model/delay-lines.md#s2-3)). | A line persists across blocks; a value lives within one. | None within a block. Lines are bounded only by the delay memory ([5.2](../../reference/src/graph/memory-limit.md#s5-2)). | Nothing to lift; listed because a general planner would see lines as values with infinite lifetime. |

A technique that breaks a constraint is out, however much it gains.
