# tutti-graph-spec

The description of a tutti audio graph and its compiled plan, as plain data with a verifier.

A `Spec` is the structure of a graph: the render configuration, the nodes with their declarations, the outputs with their channel maps, and the audio and event wires. Its fields are private and only its edits (`add`, `add_output`, `remove`, `connect`, `disconnect`) change it, so every `Spec` is valid: keys are unique, every wire joins two existing ports of equal channel maps, and the wires form no cycle. A refused edit changes nothing. One latency budget, `MAX_LATENCY` (10 s at 192 kHz), bounds the latency a node states (`add` refuses more with `EditError::Latency`) and every arrival, the largest latency summed over the paths into a node or output (`connect` refuses a wire that would pass it with `EditError::PathLatency`). So no delay in a plan is longer than the budget, and a graph built by accepted edits always compiles to a plan `verify` accepts. The events a join of event wires holds are the sum of its sources' `EventCapacity`, and never more than `EventCapacity::MAX`: `connect` refuses the wire that would pass it (`EditError::JoinCapacity`) and `verify` refuses a plan whose join does. A `Spec` holds no gain, range, fade, mode, mix or smoothing.

A `Plan` is what a compiler makes of a `Spec`: a `Program` (the ops of one block and the values they read and write), the `Slots` (which run holds each value) and a `Schedule` (the stages and order of the tasks). `VerifiedPlan::verify(&spec, plan)` is the only way to make a `VerifiedPlan`. It checks that the plan is well formed, that every read follows its write, and that values sharing a run are never live in one stage, using only the plan and the `Spec`. The audio side runs only a `VerifiedPlan`.

```rust
use tutti_buffers::{ChannelMap, MaxBlock};
use tutti_graph_node::{Declaration, RenderConfig, RenderMode};
use tutti_graph_spec::{AudioWire, NodeKey, Port, Spec};
use tutti_units::{Latency, SampleRate, Samples};

let config = RenderConfig::new(SampleRate::HZ_48000, MaxBlock::of(Samples::new(64))).mode(RenderMode::Offline);
let mut spec = Spec::new(config);
let source = Declaration::new(Latency::ZERO).audio_output(ChannelMap::STEREO).build()?;
let [from] = source.audio_outputs().indices()?;
spec.add(NodeKey::new(1), source)?;
let to = spec.add_output(NodeKey::new(2), ChannelMap::STEREO)?;
spec.connect(AudioWire::new(Port::new(NodeKey::new(1), from), to))?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

The crate has no I/O, no thread and no `unsafe`.
