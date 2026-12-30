# The crates and their layering

<a id="s3"></a>

This page answers where a piece of code lives. The workspace is ten crates, and a change usually starts in the one that owns
the thing changed.

A change to what a node can declare, for example, starts in `tutti-graph-node`. It may then need the compiler and the
verifier to read the new field.

```text
tutti-graph-pool, tutti-graph-memory                                  (the graph crates with unsafe; they know no graph)
      ▲
tutti-graph-node ──▶ tutti-graph-spec ──▶ tutti-graph-plan ──▶ tutti-graph
                              └──────────▶ tutti-graph-render ──▶ (and pool)

tutti-graph-node ──▶ tutti-graph-controls ──▶ tutti-graph-transport
tutti-graph-idle                                                      (of no graph crate)
tutti-graph-node, tutti-graph ──▶ tutti-graph-contract                (for the tests of a node)
```

`node`, `pool` and `memory` depend on no graph crate; `spec` depends on `node` alone and owns its task graph
(`TaskGraph`) and its task id (`TaskId`); `plan` and `render` depend on `spec` and not on each other, and `render` also
on `pool`; `render` and `tutti-graph` also depend on `memory`; `tutti-graph` depends on all of those.

`controls`, `transport` and `idle` are for writers of nodes, and `tutti-graph` depends on none of them. `controls`
depends on `node`; `transport` on `controls` and `node`; `idle` on no graph crate.

`contract` is for the tests of a node; it depends on `node` and, for the check of a removed node, on `tutti-graph`.

Every graph crate but `pool`, `memory` and `contract` carries `#![forbid(unsafe_code)]`. `contract` denies it and
allows one module, its counting allocator.

The requirements that bind the layering are [R19](../../../reference/src/requirements/crates.md#r19) to [R23](../../../reference/src/requirements/crates.md#r23), in the [reference](../../../reference/src/requirements/crates.md). The crate's own
`//!` documentation is the guide to its public API; this table names what each crate exports.

| Crate | Side | One job | Main public types |
|---|---|---|---|
| `tutti-graph-node` | interface | States what a node is | `Node`, `Processor`, `BackgroundWork`, `Due`, `WorkContext`, `WorkError`, `ErrorReporter`, `ErrorReceiver`, `Readiness`, `Continuity`, `Running`, `PrepareContext`, `RenderConfig`, `RenderMode`, `Declaration`, `DeclarationError`, `Ports`, `PortKind`, `PortIndex`, `PortLabel`, `MAX_PORTS_PER_KIND`, `FixedRate`, `RelativeRate`, `OutputRate`, `Rate`, `RateLimiter`, `EventPortState`, `EventWriter`, `AudioInput`, `AudioOutput`, `AudioInPlace`, `EventInput`, `EventOutput`, `EventInPlace`, `AudioSource`, `AudioSink`, `EventSource`, `EventSink`, `Io`, `IoError`, `OutputFrame`, `Alignment`, `Arrival`, `PortViews`, `AudioInputs`, `AudioOutputs`, `PrepareError`, `RingTooLarge`, `TooManyPorts`, `WrongPortCount`, `RestSlotsError`; `testing` (`NodeRig`, `RunError`) |
| `tutti-graph-controls` | interface | Knobs with control inputs, and the other values a node shares with the program | `Ports`, `Control`, `Choice`, `Grid`, `GridCell`, `DesignedValues`, `Setting`, `PublishedValueReader`, `PlaceSource`, `PlaceReader`, `PlaceTable`, `Replacer`, `ReplacerWork`, `Handoff`, `ProcessorAlive` |
| `tutti-graph-transport` | interface | The song's transport, from the program or a host to the nodes | `TransportPublisher`, `HostTransportWriter`, `TransportSource`, `SyncedTransport`, `TransportReadings`, `SongLock`; `tempo_sync` |
| `tutti-graph-contract` | tests | Checks that a node keeps the rules | `check_node`, `NodeCheck`, `Report`, `Check`, `Failure`, one function for each rule, `render`, `Calls`, `Rendered`, `Instance`, `Shape`, `InputBlock`, `Source`, `sound_between_silences`, `MAX_SIGNALS`, `MAX_CONTROLS`, `Gap`, `Change`, `LatencyBy`, `Release`, `Released`, `IdleSummary`, `SinkReading`, `Combine`, `Counting` |
| `tutti-graph-idle` | audio | When a node has nothing left to play; `no_std` | `Idle`, `RingOut` |
| `tutti-graph-spec` | interface | The model as data, and the checks of `Plan::verify` | `Topology`, `EditError`, `EventRates`, `Signal`, `AudioSignal`, `EventSignal`, `AudioLineSource`, `BitMatrix`, `BitRow`, `DisjointSets`, `AnyLineSource`, `AnyValueId`, `Reading`, `Lifetimes`, `DrainingWire`, `GenerationRange`, `NodeKey`, `Port`, `Wire`, `SignalKind`, `Timing`, `Site`, `Program`, `ValueSizes`, `ValueId`, `DelayLine`, `DelayLines`, `GraphOutput`, `Input`, `InPlace`, `Operation`, `NodeCall`, `PortValues`, `Sum`, `Delay`, `ValueCopy`, `TaskGraph`, `TaskGraphBuilder`, `TaskHandle`, `Task`, `TaskId`, `Priority`, `OperationId`, `Draft`, `Storage`, `ValueLayout`, `Plan`, `VerifyError` |
| `tutti-graph-pool` | audio | Runs a `Schedule`'s tasks on the caller and its workers; knows no graph | `ThreadPoolBuilder`, `ThreadPool`, `ThreadBuilder`, `ThreadPoolBuildError`, `PerThread`, `Schedule`, `ScheduleError`, `ScheduledTask`, `TaskIndex`, `SpinBudget`, `Clock`, `MonotonicClock`, `ExclusiveCell`, `ExclusiveGuard`; `testing` |
| `tutti-graph-memory` | control and audio | Arenas of zeroed memory, fixed (`Arena`) or growable (`Memory`); knows no graph | `Arena`, `Memory`, `Allocation`, `Buffer`, `SharedBuffer`, `Region`, `UNIT`, `MAX_ALLOCATIONS`, `Ref`, `RefMut`, `AllocError`, `CapacityError`, `ForeignAllocation`, `BufferTooLong`, `BorrowError`, `BorrowMutError` |
| `tutti-graph-plan` | control, pure | The compiler: a graph and weights to a plan, for any largest block | `compile`, `draft`, `Weights`, `CompileError` |
| `tutti-graph-render` | audio | Builds instances from plans and handles; renders blocks | `Renderer`, `Control`, `Metrics`, `Instance`, `BuildError`, `LineStorage`, `LogDrain`, `NodeHandle`, `NodeState`, `NodeMetrics`, `Release`, `ReleaseQueue`, `ReleaseSource` |
| `tutti-graph` | control | The library's front: the control half of a running graph (edits, the memory, commit, reclaim), the queue of background work, and the builder of both halves and the log drain | `Graph<F>`, `GraphBuilder<F>`, `GraphParts<F>`, `GraphBuildError`, `AddError<F>`, `CommitError`, `WorkQueue`; the types an app writing nodes and driving a graph names, re-exported at the root; the ends a wire joins and the port lists under `port`, the plan's data under `topology`, the log records under `log` and the worker-pool types under `pool` |
