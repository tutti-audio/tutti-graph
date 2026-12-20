# tutti-graph-plan

The compiler of the tutti graph: it turns a `Topology` into a `Plan` that the verifier of
`tutti-graph-spec` accepted.

`compile(&graph, &lifetimes, &weights, &strategy)` runs these steps, and `draft` stops before the last. `lifetimes` (`Lifetimes`) states the plan each event wire entered at and the draining wires whose events may still be on a line or inside the nodes after it: each has a delay of its own and its rate counts at its sink.

1. `lower`: one group of operations for each node and output, in `Topology::topological_order`. A port with no wire reads silence, a port with one wire its source's value or a delay of it, a port with several their sum, and the delays of its draining wires come after its wires. A delay several groups read sits at the end of the group that feeds its line; a draining wire's delay that comes before the group feeding its line makes that group wait for it. An in-place port changes its input when nothing else reads it, and a copy otherwise.
2. A `Cluster` cuts the groups into tasks. The dataflow strategy's `MaximalChains` joins `u` to `v` where `u` has one edge out and `v` one edge in.
3. An `Order` makes the `TaskGraph`. The dataflow strategy's `CriticalPath` keeps the transitive reduction of the edges the data needs, and ranks each task by its b-level under the `Weights`: the weight of the heaviest path from it to the end.
4. A `Place` gives every value an offset. The dataflow strategy's `BestFit` places the longest first in the smallest gap among the values it may be live with, so memory is reused along the order of the task graph and no edge is added for it.
5. `Plan::verify`, which shares no code with the compiler.

The weights change only the priorities: the tasks, their edges and the offsets are functions of the graph alone. `Strategy::staged` is the stage design (stage layering and size classes), which the board measures the dataflow strategy against.

A plan counts audio in planes and events in slots and holds for any block length; the renderer multiplies by its own. The compiler checks no limit beyond what an address can count: memory is the editor's to bound.

The crate has no I/O, no thread and no `unsafe`.

## Specification and guide

The rules this crate follows are in [The tutti-graph Reference](../../docs/reference/src/README.md): [4.3 The compiler](../../docs/reference/src/requirements/compiler.md), [2.5 Tasks and the task graph](../../docs/reference/src/model/tasks.md), [2.6 Storage](../../docs/reference/src/model/storage.md). How it is built and tested is in [The Contributor Guide](../../docs/dev-guide/src/README.md): [`tutti-graph-plan`](../../docs/dev-guide/src/crates/plan.md), [The simplifications](../../docs/dev-guide/src/simplifications.md), [Strategies](../../docs/dev-guide/src/strategies/policy.md).

