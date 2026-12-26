# `tutti-graph-plan`

<a id="s3-4"></a>

This crate is the compiler: it turns a graph into the list of tasks and memory offsets the renderer runs. Open this page
before you change a step of it.

For the [diamond](../../../reference/src/model/diamond.md) it produces four tasks and room for three stereo values.

The compiler is plain functions that `compile(&Topology, &Lifetimes, &Weights) -> Result<Plan, CompileError>` calls in this
order, and `draft` stops before the last step. `draft` also refuses, before it places anything, a graph with more values, nodes or arena units than a `u32` counts. None takes a largest block: the plan holds for any ([R145](../../../reference/src/requirements/compiler.md#r145)).

```text
graph.timing()                          // Timing: arrivals, alignment, slack
graph.event_rates(lifetimes)            // EventRates: the rate of every event port (D72); a saturated one is refused here
lower(graph, &timing, &rates, lifetimes, graph.topological_order())
                                        // one group per vertex: values, ties and copies, delays, outputs
maximal_chains(&edges)                  // the tasks: maximal chains (D51)
prioritized_task_graph(dependencies, &reach, weights)
                                        // TaskGraph: reduced task edges, b-level priorities (D52)
place(&lowering, &tasks, &reach)        // Storage: best-fit offsets of the occupants, in planes and slots (D19, D54, D63)
Plan::verify(graph, lifetimes, draft)?  // the five checks; derives the line table, arrivals, alignment, silence width (D74)
```

`lower` makes one group per vertex of `N`, holding the delays and sums of its input ports and then its `NodeCall`; the
renderer-visible form is the tasks. The compiler removes no node ([R74](../../../reference/src/requirements/compiler.md#r74)).
