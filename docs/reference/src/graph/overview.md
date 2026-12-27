# 5. The `Graph`

<a id="s5"></a>

This chapter describes `Graph`, the half of a running graph that stays on your thread, and how it is built. For example,
`Graph::<f32>::builder().workers(0).build()` gives the graph, the renderer and the log drain, with no worker thread.

`Graph<F>` in `tutti-graph` keeps the wanted `Topology`, the node entries (each node's handle and metrics), the
`LineStorage` ([D73](../model/delay-lines.md#d73)), the memory ([D77](memory-limit.md#d77)), the wires of the running
plan and the draining wires ([D80](../model/editing.md#d80)) and the control end of the swap.

`Graph::builder().build() -> GraphParts { graph, renderer, work_queue, log }` makes both halves ([D76](overview.md#d76)); the
renderer has no instance until the first commit, and a block before it renders no output. The `Graph` has no lifecycle
state.

The `RenderConfig` is fixed for the life of a graph: a new rate, block or mode is a new graph the session builds from
declarations.

<a id="d75"></a>**D75 Names.** The model is `Topology`; the control half of a running graph is `Graph<F>`; its audio half is `Renderer<F>`.
The control object is named for the thing it holds, not for editing it.

<a id="d76"></a>**D76 Construction.** `Graph::builder()` returns a builder with a default for every setting:

- `workers` (default: the available parallelism less one, since the rendering thread is a participant).
- `spawn_handler` (default: the graph starts, names and joins its workers, as `rayon::ThreadPoolBuilder` does, and each
  requests real-time priority through `thread-priority` when it starts, so the pool's bound on a block's wait holds; a
  refused request is counted, never fatal). Given a spawn handler, the graph starts no thread and the handler sets each
  thread's priority.
- `memory_limit` (default: none; a cap the memory never grows past).
- `log_capacity` (default 1024; the records each participant holds between two drains).

`GraphBuilder<F>` is generic over the float, so `build() -> Result<GraphParts<F>, GraphBuildError>` needs no annotation;
it builds the `RenderConfig` from the builder's settings (48 kHz, a largest block of 512 frames and `Realtime` unless
set), the pool and the memory and hands the pool to the renderer and the memory to the graph.

The graph joins the workers it started that have returned when it is dropped; a worker returns once the renderer is
dropped ([R98](../renderer/failure.md#r98)). A refused request for real-time priority is counted in
`Graph::workers_without_priority()`. `Graph::new` does not exist: the control half is never the constructor of the audio
half.
