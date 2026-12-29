# Contributing to tutti-graph

## What belongs here

The graph: nodes, ports, wires, the compiler from a description to a checked plan, and the
renderer. The views of audio and events are in
[tutti-buffers](https://github.com/tutti-audio/tutti-buffers), the quantities and ranges in
[tutti-units](https://github.com/tutti-audio/tutti-units), and the real-time primitives in
[tutti-rt](https://github.com/tutti-audio/tutti-rt). There is no session, plugin, MIDI port or
device code here: those sit above.

A render is bit-identical with any number of threads. The plan is verified to be independent of
the schedule before it runs, and a test compares one thread with many.

## Levels

Dependencies point only down this order. `tutti-graph-plan` and `tutti-graph-render` do not depend
on each other, except that the renderer's tests compile the plans they render.

```text
tutti-graph-pool, tutti-graph-memory                   (the crates with unsafe; they know no graph)
      ▲
tutti-graph-node ──▶ tutti-graph-spec ──▶ { tutti-graph-plan , tutti-graph-render } ──▶ tutti-graph
tutti-graph-node ──▶ tutti-graph-controls ──▶ tutti-graph-transport
tutti-graph-idle                                       (depends on no graph crate)
```

| Level | Crate | What it is |
|---|---|---|
| 0 | `tutti-graph-pool` | The worker pool: runs a schedule's tasks on the calling thread and on every worker that joins. It knows no graph, has `unsafe` and carries loom models. |
| 0 | `tutti-graph-memory` | Zeroed memory for real-time use: a fixed `Arena`, refusing by name when full, and a `Memory` of arenas that grows as a `Vec` does under an optional limit, with typed buffers that threads borrow by range. It knows no graph, has `unsafe` and carries loom models. |
| 0 | `tutti-graph-node` | The node interface: `Node`, `Declaration`, ports, `RenderConfig` and the processor an audio thread runs. |
| 0 | `tutti-graph-idle` | For writers of nodes: when a node has nothing left to play. `no_std`. |
| 1 | `tutti-graph-controls` | For writers of nodes: knobs with control inputs, settings and other values a node shares with the program. Carries a loom model. |
| 1 | `tutti-graph-spec` | The IR (`Topology`: the nodes and wires, and its edits), the `Plan` and the verifier. |
| 2 | `tutti-graph-transport` | The song's transport, as the program moves it or a host dictates it and as a node reads it. |
| 2 | `tutti-graph-plan` | The compiler from a `Topology` to a verified plan: pure functions, no I/O, no thread, no `unsafe`. |
| 2 | `tutti-graph-render` | The renderer: runs a verified plan block by block over the pool, with no allocation, lock or wait on the audio thread. |
| 3 | `tutti-graph` | The library's front: `Graph<F>`, which an application adds, connects, removes and commits through, and `Graph::builder()`, which makes it with its `Renderer` and the `LogDrain` of what nodes log. |

Every graph crate but the pool and the memory carries `#![forbid(unsafe_code)]`.

## Checks

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features --locked
cargo deny check
ci/check-revisions.sh Cargo.lock
bash docs/check-tests.sh
bash docs/check-readers.sh
```

CI also runs the loom models of the pool, the memory and the controls, a build at the minimum versions, builds
for targets without `std` and for the web, and a check of what each package holds; see
`.github/workflows/ci.yml`.

## Tests and documentation

How to test, with the allocation check, the loom models and the benches, is in
[How to test](docs/dev-guide/src/testing.md). `docs/check-tests.sh` checks that every test the
reference names exists, and `docs/check-readers.sh` that the crates nodes are written with build no
reader the graph does not know of. The README examples of the crates are compiled by `cargo test`; their
`[dependencies]` blocks are not checked, and nor is the example of the repository's README, which
is the one of `tutti-graph`.

There are two books:

- [The tutti-graph Reference](docs/reference/src/README.md): the specification, with its numbered
  requirements and the tests that show them.
- [The tutti-graph Contributor Guide](docs/dev-guide/src/README.md): the crates, the general
  problem the compiler solves, how to test, and the decisions.

Build them with `mdbook build docs/reference` and `mdbook build docs/dev-guide`. Each crate's API
is in its rustdoc.

## Dependencies

Every dependency is declared once, in the root `[workspace.dependencies]`. The crates of
`tutti-units`, `tutti-buffers` and `tutti-rt` are git dependencies pinned by full revision until
they are on crates.io. Each upstream repository is pinned at exactly one revision.

## Releasing

crates.io refuses a crate with a git dependency, so these crates are published after the upstream
ones (release-plz publishes in dependency order). See [RELEASING.md](RELEASING.md).

## Minimum Rust version

Rust 1.100. Raising it is a minor release.
