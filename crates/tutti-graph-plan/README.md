# tutti-graph-plan

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-graph/blob/main/Cargo.toml)
[![ci](https://github.com/tutti-audio/tutti-graph/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-graph/actions/workflows/ci.yml)

Turns an audio graph into a plan of work: what to compute, in what order, and in which memory.

**Most programs use [`tutti-graph`](https://github.com/tutti-audio/tutti-graph/tree/main/crates/tutti-graph)**, which calls this crate for you.

- Finds which parts of a graph can be computed at the same time.
- Reuses memory between signals that are never needed together.
- Checks every plan with separate code before it may be played.

## Example

```toml
[dependencies]
tutti-graph-plan = { git = "https://github.com/tutti-audio/tutti-graph" }
tutti-graph-node = { git = "https://github.com/tutti-audio/tutti-graph" }
tutti-graph-spec = { git = "https://github.com/tutti-audio/tutti-graph" }
tutti-buffers = { git = "https://github.com/tutti-audio/tutti-buffers", rev = "c7a169b9d93cc75959d4bd389025eefb3ce7f18a" }
```

The `rev`s must be the ones in the [workspace manifest](https://github.com/tutti-audio/tutti-graph/blob/main/Cargo.toml), or Cargo builds two copies of those crates whose types do not match.

A stereo source wired to an output, compiled:

```rust
use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_graph_node::Declaration;
use tutti_graph_plan::{Weights, compile};
use tutti_graph_spec::{Lifetimes, NodeKey, Port, Topology, Wire};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // A graph: a stereo source wired to an output.
    let mut topology = Topology::new();
    let mut source = Declaration::new();
    let from = source.audio_output(ChannelMap::STEREO);
    topology.add_node(NodeKey::new(1), source)?;
    let to = topology.add_output(NodeKey::new(2), ChannelMap::STEREO)?;
    topology.connect(Wire::audio(Port::new(NodeKey::new(1), from), to))?;

    // No earlier plans (`Lifetimes`), and no timings of the nodes (`Weights`).
    let plan = compile(&topology, &Lifetimes::new(), &Weights::default())?;
    // Inputs with no wire read a shared buffer of silence, as wide as the widest port.
    assert_eq!(plan.silence_width(), ChannelCount::STEREO);
    Ok(())
}
```

Build the documentation with `cargo doc --open -p tutti-graph-plan`. The rules the compiler follows are in [the reference](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/README.md) ([the compiler](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/requirements/compiler.md), [tasks](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/model/tasks.md), [storage](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/model/storage.md)); how it is built is in [the contributor guide](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/crates/plan.md).

It needs the standard library and native 64-bit atomics, and Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/tutti-audio/tutti-graph/blob/main/LICENSE-APACHE) or [MIT license](https://github.com/tutti-audio/tutti-graph/blob/main/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
