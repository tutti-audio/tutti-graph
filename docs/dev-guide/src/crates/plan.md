# `tutti-graph-plan`

<a id="s3-4"></a>

The compiler is plain functions that `compile(&Topology, &Lifetimes, &Weights, &Strategy) -> Result<Plan, CompileError>` calls in this
order, and `draft` stops before the last step. None takes a largest block: the plan holds for any ([R145](../../../reference/src/requirements/compiler.md#r145)).

```text
order(&graph)                          // Vec<NodeKey>: Kahn, ties by key
graph.timing()                         // Timing: arrivals, alignment, slack
graph.event_rates(&lifetimes)         // EventRates: the rate of every event port (D72); a saturated one is refused here
lower(&graph, &timing, &rates, &lifetimes, &order)   // Lowering: groups per vertex, values, ties and copies, delays, outputs
strategy.cluster.chains(..)              // the tasks: maximal chains (D51)
strategy.order.order(..)                 // TaskGraph: reduced task edges, b-level priorities (D52)
strategy.place.place(..)                 // Storage: best-fit offsets of the occupants, in planes and slots (D19, D54, D63)
Plan::verify(&graph, &lifetimes, draft)?             // the five checks; derives the line table, arrivals, alignment, silence width (D74)
```

`lower` makes one group per vertex of `N`, holding the delays and sums of its input ports and then its `NodeCall`; the
renderer-visible form is the tasks. The compiler removes no node ([R74](../../../reference/src/requirements/compiler.md#r74)).
