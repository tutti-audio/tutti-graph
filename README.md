# tutti-graph

The audio graph of tutti, in small crates: the traits a node implements, the description of a graph and the plan compiled from it, the renderer that runs the plan on the audio thread, the worker pool that runs its tasks in parallel, and the editor an application changes the graph through.

A render is bit-identical at any number of participating threads: the plan is verified to be independent of the schedule before it runs, and one test compares one thread against many.

## Scope

This repository holds the graph: nodes, ports, edges, the compiler from a description to a verified plan, and the renderer. It does not hold the views of audio and events ([tutti-buffers](https://github.com/tutti-audio/tutti-buffers)), the quantities and ranges ([tutti-units](https://github.com/tutti-audio/tutti-units)) or the real-time primitives ([tutti-rt](https://github.com/tutti-audio/tutti-rt)). It has no session, plugin, MIDI or device code: those sit above it.

## Crates

Dependencies point only down this order; `tutti-graph-plan` and `tutti-graph-render` do not depend on each other.

```
tutti-graph-pool                                       (the only crate with unsafe)
      ▲
tutti-graph-node ──▶ tutti-graph-spec ──▶ { tutti-graph-plan , tutti-graph-render } ──▶ tutti-graph
```

| Level | Crate | What it is | Status |
|---|---|---|---|
| 0 | `tutti-graph-pool` | The worker pool: runs a schedule's tasks on the calling thread and on every worker that joins. The only crate with `unsafe`; it carries the loom models. | built |
| 0 | `tutti-graph-node` | The node interface: `Node`, `Declaration`, ports, `RenderConfig` and the processor an audio thread runs. | |
| 1 | `tutti-graph-spec` | The IR (`Graph` and its edits), the `Plan` and the verifier. | built |
| 2 | `tutti-graph-plan` | The compiler from a `Graph` to a verified plan: pure functions, no I/O, no thread, no `unsafe`. | not yet built |
| 2 | `tutti-graph-render` | The renderer: runs a verified plan on the audio thread. | not yet built |
| 3 | `tutti-graph` | The editor: `Graph<F>`, the one handle an application adds, connects and removes nodes through. | not yet built |

Every graph crate but the pool carries `#![forbid(unsafe_code)]`.

## Dependencies

Every dependency is declared once, in the root `[workspace.dependencies]`. The crates of `tutti-units`, `tutti-buffers` and `tutti-rt` are git dependencies pinned by full revision until they are on crates.io, and crates.io refuses a crate with a git dependency, so these crates are published after them (release-plz publishes in dependency order). Each upstream repository is pinned at exactly one revision. See [RELEASING.md](RELEASING.md).

## Licence

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT licence](LICENSE-MIT) at your option.
