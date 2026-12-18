# tutti-graph-spec

The description of a tutti audio graph and its compiled plan, as plain data with a verifier.

A `Graph` is the structure of a graph: the nodes with their declarations, the outputs with their channel maps, and the audio and event wires. Its fields are private and only its edits (`add`, `add_output`, `remove`, `connect`, `disconnect`) change it, so every `Graph` is valid: keys are unique, every wire joins two existing ports of equal channel maps, and the wires form no cycle. A refused edit changes nothing. One latency budget, `MAX_LATENCY` (10 s at 192 kHz), bounds the latency a node states (`add` refuses more with `EditError::Latency`) and every arrival, the largest latency summed over the paths into a node or output (`connect` refuses a wire that would pass it with `EditError::PathLatency`). So no delay in a plan is longer than the budget, and a graph built by accepted edits always compiles to a plan `verify` accepts. The events a sum of event wires holds are the sum of its sources' `EventCapacity`, and never more than `EventCapacity::MAX`: `connect` refuses the wire that would pass it (`EditError::SumCapacity`) and `verify` refuses a plan whose join does. A `Graph` holds no gain, range, fade, mode, mix or smoothing.

A `Draft` is what a compiler makes of a `Graph`: a `Program` (the ops of one block and the values they read and write), the `Buffers` (which buffer holds each value, and the width of the idle buffer that an input port with no wire reads) and the stages (where each stage of the tasks ends). `Plan::verify(&graph, draft)` is the only way to make a `Plan`. It checks that the draft is well formed, that every read follows its write, and that values sharing a buffer are never live in one stage, using only the draft and the `Graph`. The audio side runs only a `Plan`.

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::Declaration;
use tutti_graph_spec::{Graph, NodeKey, Port, Wire};
use tutti_units::Latency;

let mut graph = Graph::new();
let source = Declaration::new(Latency::ZERO).audio_output(ChannelMap::STEREO).build()?;
let [from] = source.audio_outputs().indices()?;
graph.add(NodeKey::new(1), source)?;
let to = graph.add_output(NodeKey::new(2), ChannelMap::STEREO)?;
graph.connect(Wire::Audio { from: Port::new(NodeKey::new(1), from), to })?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

The crate has no I/O, no thread and no `unsafe`.
