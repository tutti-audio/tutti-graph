# The crates and their layering

<a id="s3"></a>

```text
tutti-graph-pool, tutti-graph-memory                                  (the graph crates with unsafe; they know no graph)
      ▲
tutti-graph-node ──▶ tutti-graph-spec ──▶ tutti-graph-plan ──▶ tutti-graph
                              └──────────▶ tutti-graph-render ──▶ (and pool)
```

`node`, `pool` and `memory` depend on no graph crate; `spec` depends on `node` alone and owns its task graph (`TaskGraph`) and its
task id (`TaskId`); `plan` and `render` depend on `spec` and not on each other, and `render` also on `pool`;
`render` and `tutti-graph` also depend on `memory`; `tutti-graph` depends on all of them. Every graph crate but `pool` and `memory` carries `#![forbid(unsafe_code)]`.

The requirements that bind the layering are [R19](../../../reference/src/requirements/crates.md#r19) to [R23](../../../reference/src/requirements/crates.md#r23), in the [reference](../../../reference/src/requirements/crates.md). The crate's own
`//!` documentation is the guide to its public API; this table names what each crate exports.

| Crate | Side | One job | Main public types |
|---|---|---|---|
| `tutti-graph-node` | interface | States what a node is | `Node`, `Processor`, `RenderConfig`, `RenderMode`, `Declaration`, `DeclarationBuilder`, `DeclarationError`, `Ports`, `PortKind`, `PortIndex`, `MAX_PORTS_PER_KIND`, `FixedRate`, `RelativeRate`, `OutputRate`, `Rate`, `RateLimiter`, `EventPortState`, `EventWriter`, `AudioInput`, `AudioOutput`, `AudioInPlace`, `EventInput`, `EventOutput`, `EventInPlace`, `AudioSource`, `AudioSink`, `EventSource`, `EventSink`, `Io`, `IoError`, `OutputFrame`, `Alignment`, `Arrival`, `PrepareError`; `testing` (`NodeRig`, `RunError`) |
| `tutti-graph-spec` | interface | The model as data, and the checks of `Plan::verify` | `Topology`, `EditError`, `EventRates`, `Lifetimes`, `DrainingWire`, `GenerationRange`, `NodeKey`, `Port`, `Wire`, `SignalKind`, `Timing`, `Site`, `Program`, `ValueSizes`, `ValueId`, `DelayLine`, `DelayLines`, `GraphOutput`, `Input`, `InPlace`, `Operation`, `NodeCall`, `PortValues`, `Sum`, `Delay`, `ValueCopy`, `TaskGraph`, `TaskGraphBuilder`, `TaskHandle`, `Task`, `TaskId`, `Priority`, `OperationId`, `Draft`, `Storage`, `ValueLayout`, `Plan`, `VerifyError` |
| `tutti-graph-pool` | audio | Runs a `Schedule`'s tasks on the caller and its workers; knows no graph | `ThreadPoolBuilder`, `ThreadPool`, `PerThread`, `Schedule`, `ScheduleError`, `ScheduledTask`, `TaskIndex`, `SpinBudget`, `Clock`, `MonotonicClock`, `ExclusiveCell`, `ExclusiveGuard`; `testing` |
| `tutti-graph-memory` | control and audio | Arenas of zeroed memory, fixed (`Arena`) or growable (`Memory`); knows no graph | `Arena`, `Memory`, `Allocation`, `Buffer`, `SharedBuffer`, `Ref`, `RefMut`, `AllocError`, `CapacityError`, `ForeignAllocation`, `BufferTooLong`, `BorrowError`, `BorrowMutError` |
| `tutti-graph-plan` | control, pure | The compiler: a graph and weights to a plan, for any largest block | `compile`, `draft`, `lower`, `Strategy`, `Cluster`, `Order`, `Place`, `MaximalChains`, `CriticalPath`, `StageLayers`, `BestFit`, `SizeClasses`, `Weights`, `CompileError`, `Lowering`, `NodeGroup`, `GroupId`, `GroupOperation`, `GroupEdges`, `Dependencies` |
| `tutti-graph-render` | audio | Builds instances from plans and handles; renders blocks | `Renderer`, `Control`, `Metrics`, `Instance`, `BuildError`, `LineStorage`, `LogDrain`, `NodeHandle`, `NodeState`, `NodeMetrics` |
| `tutti-graph` | control | The library's front: the control half of a running graph (edits, the memory, commit, reclaim, rebalance), and the builder of both halves and the log drain | `Graph<F>`, `GraphBuilder<F>`, `GraphParts<F>`, `GraphBuildError`, `AddError<F>`, `CommitError`; the types an app writing nodes and driving a graph names, re-exported at the root; the ends a wire joins and the port lists under `port`, the plan's data under `topology`, the log records under `log` and the worker-pool types under `pool` |
