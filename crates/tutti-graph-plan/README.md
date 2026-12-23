# tutti-graph-plan

The compiler of the tutti graph: it turns a `Topology` into a `Plan` that the verifier of
`tutti-graph-spec` accepted.

```rust
use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_graph_node::Declaration;
use tutti_graph_plan::{Weights, compile};
use tutti_graph_spec::{Lifetimes, NodeKey, Port, Topology, Wire};

// A stereo source wired to an output.
let mut topology = Topology::new();
let mut source = Declaration::new();
let from = source.audio_output(ChannelMap::STEREO);
topology.add_node(NodeKey::new(1), source)?;
let to = topology.add_output(NodeKey::new(2), ChannelMap::STEREO)?;
topology.connect(Wire::audio(Port::new(NodeKey::new(1), from), to))?;

let plan = compile(&topology, &Lifetimes::new(), &Weights::default())?;
assert_eq!(plan.silence_width(), ChannelCount::STEREO);
# Ok::<(), Box<dyn std::error::Error>>(())
```

`compile(&topology, &lifetimes, &weights)` runs these steps, and `draft` stops before the last. `lifetimes` (`Lifetimes`) states the plan each event wire entered at and the draining wires whose events may still be on a line or inside the nodes after it: each has a delay of its own and its rate counts at its sink.

1. `lower`: one group of operations for each node and output, in `Topology::topological_order`. A port with no wire reads silence, a port with one wire its source's value or a delay of it, a port with several their sum, and the delays of its draining wires come after its wires. A delay several groups read sits at the end of the group that feeds its line; a draining wire's delay that comes before the group feeding its line makes that group wait for it. An in-place port changes its input when nothing else reads it, and a copy otherwise.
2. The groups are cut into tasks: maximal chains join `u` to `v` where `u` has one edge out and `v` one edge in.
3. The `TaskGraph` keeps the transitive reduction of the edges the data needs, and ranks each task by its b-level under the `Weights`: the weight of the heaviest path from it to the end.
4. Every value gets an offset: best fit places the longest first in the smallest gap among the values it may be live with, so memory is reused along the order of the task graph and no edge is added for it.
5. `Plan::verify`, which shares no code with the compiler.

The weights change only the priorities: the tasks, their edges and the offsets are functions of the graph alone.

A plan counts audio in planes and events in slots and holds for any block length; the renderer multiplies by its own. The compiler checks no limit beyond what an address can count: memory is the editor's to bound.

The crate has no I/O, no thread and no `unsafe`.

## Specification and guide

The rules this crate follows are in [The tutti-graph Reference](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/README.md): [4.3 The compiler](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/requirements/compiler.md), [2.5 Tasks and the task graph](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/model/tasks.md), [2.6 Storage](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/model/storage.md). How it is built and tested is in [The Contributor Guide](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/README.md): [`tutti-graph-plan`](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/crates/plan.md), [The simplifications](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/simplifications.md), [Strategies](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/strategies/policy.md).

