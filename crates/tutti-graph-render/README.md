# tutti-graph-render

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-graph/blob/main/Cargo.toml)
[![ci](https://github.com/tutti-audio/tutti-graph/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-graph/actions/workflows/ci.yml)

The audio-thread half of an audio graph: it plays a graph that was prepared on another thread.

**Most programs use [`tutti-graph`](https://github.com/tutti-audio/tutti-graph/tree/main/crates/tutti-graph)**, which drives this crate for you.

- Computes a graph of audio processors, block by block, on one thread or many.
- Swaps in a changed graph between two blocks, and gives the old one back to be freed elsewhere.
- Never allocates, locks or waits on the audio thread.
- The same output, sample for sample, on any number of threads.

## Example

```toml
[dependencies]
tutti-graph-render = { git = "https://github.com/tutti-audio/tutti-graph" }
tutti-graph-plan = { git = "https://github.com/tutti-audio/tutti-graph" }
```

One node, compiled, sent to the renderer and rendered in memory:

```rust
use std::collections::BTreeMap;
use tutti_graph_render::tutti_buffers::{ChannelMap, MaxBlock};
use tutti_graph_render::tutti_graph_memory::Memory;
use tutti_graph_render::tutti_graph_node::{
    AudioOutput, Declaration, Io, Processor, RenderConfig, RenderMode,
};
use tutti_graph_plan::{Weights, compile};
use tutti_graph_render::tutti_graph_pool::ThreadPoolBuilder;
use tutti_graph_render::{Instance, LineStorage, NodeState, Renderer};
use tutti_graph_render::tutti_graph_spec::{Lifetimes, NodeKey, Port, Topology, Wire};
use tutti_graph_render::tutti_rt_seqlock::Generation;
use tutti_graph_render::tutti_units::Samples;

/// Writes `1.0` to its one output.
struct Ones(AudioOutput);

impl Processor<f32> for Ones {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        for plane in io.audio_output(self.0).iter_mut() {
            plane.fill(1.0);
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Describe the graph: a source wired to an output.
    let mut topology = Topology::new();
    let mut source = Declaration::new();
    let out = source.audio_output(ChannelMap::MONO);
    topology.add_node(NodeKey::new(1), source.clone())?;
    let sink = topology.add_output(NodeKey::new(2), ChannelMap::MONO)?;
    topology.connect(Wire::audio(Port::new(NodeKey::new(1), out), sink))?;

    let (state, _metrics) = NodeState::new(Box::new(Ones(out)), &source);
    let nodes = BTreeMap::from([(NodeKey::new(1), state.into_handle())]);

    // The renderer, its control end and its log. A pool with no worker renders on one thread.
    let config = RenderConfig::new(
        RenderConfig::DEFAULT_SAMPLE_RATE,
        MaxBlock::new(Samples::new(64)).expect("not zero"),
        RenderMode::Realtime,
    );
    let pool = ThreadPoolBuilder::new().build()?;
    let (mut renderer, mut control, _log) = Renderer::new(pool, config, 64);

    // Compile the graph, make it ready to run, and send it.
    let (mut memory, mut lines) = (Memory::new(), LineStorage::new());
    let plan = compile(&topology, &Lifetimes::new(), &Weights::default())?;
    let ticket = Generation::new(1);
    let instance = Instance::new(plan, &control, &nodes, &mut lines, &mut memory, ticket)?;
    assert!(control.send(Box::new(instance)).is_ok());

    // The audio side.
    let mut heard = Vec::new();
    renderer.render(Samples::new(64), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
    assert_eq!(heard, [1.0; 64]);
    assert_eq!(control.metrics().running_generation(), ticket);

    // Dropping the renderer gives every instance back, to free on this side.
    drop(renderer);
    while let Some(instance) = control.take_back() {
        assert!(instance.free(&mut memory).is_ok());
    }
    Ok(())
}
```

Build the documentation with `cargo doc --open -p tutti-graph-render`. The rules the renderer follows are in [the reference](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/README.md) ([the link](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/renderer/link.md), [one block](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/renderer/block.md), [delay lines](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/renderer/delay-lines.md), [the audio thread](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/requirements/audio-thread.md)).

It needs the standard library and native 64-bit atomics, and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-graph/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-graph/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
