# tutti-graph-spec

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-graph/blob/main/Cargo.toml)
[![CI](https://github.com/tutti-audio/tutti-graph/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-graph/actions/workflows/ci.yml)

Describe an audio graph as data: its nodes, its outputs and the cables between them.

- Build a graph that is always valid: a wrong wire or a loop is refused.
- Ask in which order the nodes run, and where a path needs a delay to line up.
- Check a compiled plan before a renderer runs it.

To build and play a graph, use [`tutti-graph`](https://github.com/tutti-audio/tutti-graph/tree/main/crates/tutti-graph), which wraps these types.

## Example

```toml
[dependencies]
tutti-graph-spec = { git = "https://github.com/tutti-audio/tutti-graph" }
tutti-graph-node = { git = "https://github.com/tutti-audio/tutti-graph" }
tutti-buffers = { git = "https://github.com/tutti-audio/tutti-buffers", rev = "c7a169b9d93cc75959d4bd389025eefb3ce7f18a" }
```

A sine wave into a gain, and the gain into a stereo output:

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::Declaration;
use tutti_graph_spec::{EditError, NodeKey, Port, Topology, Wire};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut sine = Declaration::new();
    let sine_out = sine.audio_output(ChannelMap::STEREO);
    let mut gain = Declaration::new();
    let gain_in = gain.audio_input(ChannelMap::STEREO);
    let gain_out = gain.audio_output(ChannelMap::STEREO);

    // You choose the keys. Outputs share them with the nodes.
    let (sine_key, gain_key, speaker) = (NodeKey::new(1), NodeKey::new(2), NodeKey::new(3));
    let mut graph = Topology::new();
    graph.add_node(sine_key, sine)?;
    graph.add_node(gain_key, gain)?;
    let speaker_in = graph.add_output(speaker, ChannelMap::STEREO)?;

    graph.connect(Wire::audio(Port::new(sine_key, sine_out), Port::new(gain_key, gain_in)))?;
    graph.connect(Wire::audio(Port::new(gain_key, gain_out), speaker_in))?;
    assert_eq!(graph.topological_order(), [sine_key, gain_key, speaker]);

    // A wire back would make a loop. It is refused, and the graph is unchanged.
    let back = Wire::audio(Port::new(gain_key, gain_out), Port::new(gain_key, gain_in));
    assert_eq!(graph.connect(back), Err(EditError::Cycle(back)));
    assert_eq!(graph.wires().count(), 2);
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-graph/blob/main/crates/tutti-graph-spec/src/lib.rs) says which type to use for what. Build it with `cargo doc --open -p tutti-graph-spec`.

It needs Rust 1.100 or later. The rules it follows are in The tutti-graph Reference: [the graph](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/model/graph.md), [the plan](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/model/plan.md), [the checks](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/model/checks.md) and [the verifier](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/requirements/verifier.md). The Contributor Guide says [how the crate is built](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/crates/spec.md) and [how its errors work](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/crates/errors.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
