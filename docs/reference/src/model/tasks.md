# 2.5 Tasks and the task graph

<a id="s2-5"></a>

This chapter defines how the operations of a block are cut into *tasks*, so that several threads can run them at once. A
task is a chain of operations that one thread runs from start to end.

The [diamond](diamond.md) has four tasks: the source, each of its two paths, and the mixer with the output.

<a id="d24"></a>**D24 Task graph.** A task is an ordered list of operations with a **head** `v_t ∈ N`, the node or
output at the head of its chain (`Task::head`). A task holds at least one operation, and the tasks partition the
operations.

`TaskGraph` holds the tasks, the **successors** of each task (in compressed form: one offsets array and one targets
array), the **required** count of each task (its edges in), and a **priority** per task. An operation has the address
`(t, k)`: task, position in the task.

`TaskGraph::build` is its only constructor: the builder pushes the tasks one after another, and each push names the
earlier tasks it waits for through handles (`TaskHandle`) that only this build can make, so every edge leads to a later
task.

The graph is acyclic by construction, and its successors and required counts are derived from the same edge lists, so
they cannot disagree: it is complete by construction ([R146](../requirements/compiler.md#r146)). Its order must imply
every data edge (V2).

It need not be a transitive reduction, and it may hold edges that no data edge asks for (storage edges,
[D64](../../../dev-guide/src/strategies/policy.md#d64)). The priority is a hint: it never changes the bits or the safety
of a render ([D68](boundary-types.md#d68)).

<a id="d14"></a>**D14 Comes before.** `θ ≺ θ′` iff `θ` and `θ′` are in one task and `θ` is listed first, or the task of
`θ′` is reachable from the task of `θ` in the task graph. `≺` is a strict partial order.

A task starts only after every task with an edge into it has finished; tasks with no path between them may run at the
same time.

<a id="d51"></a>**D51 Chain.** The compiler contracts an edge `(u, v)` of the dataflow DAG between two vertices of `N`
(a node or an output with its operations) when `u` has one edge out and `v` one edge in.

Each read of a value, each delay that follows its feeder and each read of an output's value is one edge, so a vertex
that reads two values of one writer has two edges.

A chain with no operation (an output with no delay and no sum) is dropped. Each remaining chain is one task. This is the
dataflow strategy's clustering (S5); the board compares others.

<a id="d52"></a>**D52 Task edges and priority.** The dataflow strategy's task graph is the transitive reduction of the edges that the data edges
induce between tasks. The priority of a task is the rank of its **b-level**: the heaviest path, under the weights,
from the task to a sink, its own weight included. Ties in rank go to the smaller source key.

**Placement of a shared delay.** A delay that several tasks read is the last operation of its feeder's task: after the
`NodeCall` of the source node for a `Source` line, or after the `Sum` for an `Output` line.

Every reader already waits for the feeder, so the placement adds no ordering, and the critical path of the task graph
equals the critical path of the operations under the weights ([T8](../requirements/compiler.md#t8)). A delay that one
task reads stays in that task.

The placement is a choice: any placement that keeps V2 is a plan ([R114](../requirements/compiler.md#r114)).

<a id="d46"></a>**D46 Weights.** `Weights: K → Duration`, the measured process time of each node, plain data the caller
builds with `from_iter` ([R70](../requirements/compiler.md#r70)).

A node never measured weighs `Weights::UNMEASURED = Duration::MAX`, which sorts before every measured weight; a task
weighs the sum of its `NodeCall` operations in nanoseconds, with no saturation, any other operation weighing zero. The
compiler reads no gauge, clock or Declaration for it.

Weights affect only the priorities ([R71](../requirements/compiler.md#r71)).
