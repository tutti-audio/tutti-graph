# tutti-graph

The audio graph of tutti, in small crates: the traits a node implements, the description of a graph and the plan compiled from it, the renderer that runs the plan on the audio thread, the worker pool that runs its tasks in parallel, the arena its memory comes from, and the `Graph` an application changes it through.

A render is bit-identical at any number of participating threads: the plan is verified to be independent of the schedule before it runs, and one test compares one thread against many.

## Scope

This repository holds the graph: nodes, ports, edges, the compiler from a description to a verified plan, and the renderer. It does not hold the views of audio and events ([tutti-buffers](https://github.com/tutti-audio/tutti-buffers)), the quantities and ranges ([tutti-units](https://github.com/tutti-audio/tutti-units)) or the real-time primitives ([tutti-rt](https://github.com/tutti-audio/tutti-rt)). It has no session, plugin, MIDI or device code: those sit above it.

## Crates

Dependencies point only down this order; `tutti-graph-plan` and `tutti-graph-render` do not depend on each other, but for the renderer's tests, which compile the plans they render.

```
tutti-graph-pool, tutti-graph-memory                   (the crates with unsafe; they know no graph)
      ▲
tutti-graph-node ──▶ tutti-graph-spec ──▶ { tutti-graph-plan , tutti-graph-render } ──▶ tutti-graph
```

| Level | Crate | What it is | Status |
|---|---|---|---|
| 0 | `tutti-graph-pool` | The worker pool: runs a schedule's tasks on the calling thread and on every worker that joins. It knows no graph, has `unsafe` and carries loom models. | built |
| 0 | `tutti-graph-memory` | Zeroed memory for real-time use: a fixed `Arena`, refusing by name when full, and a `Memory` of arenas that grows as a `Vec` does under an optional limit, with typed buffers that threads borrow by range. It knows no graph, has `unsafe` and carries loom models. | built |
| 0 | `tutti-graph-node` | The node interface: `Node`, `Declaration`, ports, `RenderConfig` and the processor an audio thread runs. | built |
| 1 | `tutti-graph-spec` | The IR (`Topology`: the nodes and wires, and its edits), the `Plan` and the verifier. | built |
| 2 | `tutti-graph-plan` | The compiler from a `Topology` to a verified plan: pure functions, no I/O, no thread, no `unsafe`. | built |
| 2 | `tutti-graph-render` | The renderer: runs a verified plan block by block over the pool, with no allocation, lock or wait on the audio thread. | built |
| 3 | `tutti-graph` | The library's front: `Graph<F>`, the control half an application adds, connects, removes and commits through, and `Graph::builder()`, which makes it with its audio half, the `Renderer`, and the `LogDrain` of what nodes log. | built |

Every graph crate but the pool and the memory carries `#![forbid(unsafe_code)]`.

## Documentation

- [The tutti-graph Reference](docs/reference/src/README.md): the specification, with its numbered requirements and the tests that show them.
- [The tutti-graph Contributor Guide](docs/dev-guide/src/README.md): the crates, the general problem the compiler solves, how to test, and the decisions.
- Each crate's API is in its `//!` rustdoc. Build the books with `mdbook build docs/reference` and `mdbook build docs/dev-guide`.

## Dependencies

Every dependency is declared once, in the root `[workspace.dependencies]`. The crates of `tutti-units`, `tutti-buffers` and `tutti-rt` are git dependencies pinned by full revision until they are on crates.io, and crates.io refuses a crate with a git dependency, so these crates are published after them (release-plz publishes in dependency order). Each upstream repository is pinned at exactly one revision. See [RELEASING.md](RELEASING.md).

## Licence

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT licence](LICENSE-MIT) at your option.
