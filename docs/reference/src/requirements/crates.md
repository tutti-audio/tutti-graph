# 3. The crates and their layering

<a id="s3"></a>

This chapter answers which crate may depend on which, and which may contain `unsafe`. The compiler, for example,
(`tutti-graph-plan`) and the renderer (`tutti-graph-render`) both use the types of `tutti-graph-spec` and never each
other.

The crates are described in the [contributor guide](../../../dev-guide/src/crates/overview.md). The requirements that bind them are below.

```text
tutti-graph-pool, tutti-graph-memory                                  (the graph crates with unsafe; they know no graph)
      ▲
tutti-graph-node ──▶ tutti-graph-spec ──▶ tutti-graph-plan ──▶ tutti-graph
                              └──────────▶ tutti-graph-render ──▶ (and pool)

tutti-graph-node ──▶ tutti-graph-controls ──▶ tutti-graph-transport
tutti-graph-idle                                                      (of no graph crate)
```

`node`, `pool` and `memory` depend on no graph crate; `spec` depends on `node` alone and owns its task graph
(`TaskGraph`) and its task index (`TaskId`); `plan` and `render` depend on `spec` and not on each other, and `render`
also on `pool`; `render` and `tutti-graph` also depend on `memory`; `tutti-graph` depends on all of those.

`controls`, `transport` and `idle` are for writers of nodes, and `tutti-graph` depends on none of them. `controls`
depends on `node`; `transport` on `controls` and `node`; `idle` on no graph crate.

Every graph crate but `pool` and `memory` carries `#![forbid(unsafe_code)]`.

<a id="r19"></a>**R19.** A crate shall be on exactly one side, or be plain shared data, or an interface crate whose items each belong to one
side: `tutti-graph-node` (`Node`, `RenderConfig` and `Declaration` belong to control, `Processor` and `Io` to audio, the
port indices are shared) and `tutti-graph-spec` (the edits of `Topology` and the checks of `Plan::verify` belong to
control; `Draft`, `Plan` and `TaskGraph` are shared data). `tutti-graph-controls` and `tutti-graph-transport` are
interface crates too: what your program holds belongs to control, what a processor reads with to audio.

The link ([6.1](../renderer/link.md#s6-1)) is the only path between the sides of the graph; no shared mutable state and
no call from one side into the other. What a node shares with your program, as `controls` and `transport` do, is the
node's and not the graph's.

*Test:* none; by construction (the manifests of the crates; a graph of dependencies is not behaviour).


<a id="r20"></a>**R20.** An audio-side crate shall not allocate, not even in a constructor; it receives memory the control side built.

*Test* (`node` realtime): `every_entry_point_of_io_runs_without_allocating_at_f32`; `every_entry_point_of_io_runs_without_allocating_at_f64` (the call builds its `Io` inside the gate). The audio side's constructors (`Io::new`) allocate nothing; `Renderer::new` and `Instance::new` are control-side.


<a id="r21"></a>**R21.** Dependencies shall point only down the order above; `plan` and `render` shall not depend on each other. The
workspace's manifest layering check holds them.

*Test:* none; by construction (the manifests).


<a id="r22"></a>**R22.** `spec` and `plan` shall be pure: no I/O, no thread, no `unsafe`; each step in them (the edits of `Topology`, the topological order, `lower`, the compiler's chains, task graph and placement, `verify`) is a deterministic function of its input. Every graph crate but
`pool` and `memory` shall carry `#![forbid(unsafe_code)]`.

*Test* (`tutti-graph-plan`): `the_compiler_is_deterministic`; `forbid(unsafe_code)` is checked by the compiler.

<a id="r23"></a>**R23.** Nothing shall cross between the sides except by a pair of 6.1. A crossing that fits no pair is a design error
to be removed, not a reason for a graph-private carrier.

*Test:* none; by construction (the only shared state is what `Renderer::new` returns).
