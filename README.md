# tutti-graph

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](Cargo.toml)
[![ci](https://github.com/tutti-audio/tutti-graph/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-graph/actions/workflows/ci.yml)

Connect pieces of audio processing together, play them, and change the connections while they play.

- Build a synthesizer, an effects chain or a mixer out of small parts.
- Add, remove and rewire parts while the sound keeps playing.
- Paths that take longer are matched by delaying the others, so sounds stay in time.
- Shares the work among processor cores, with the same output on any number of them.
- The audio thread never allocates, locks or waits.

## Example

```toml
[dependencies]
tutti-graph = { git = "https://github.com/tutti-audio/tutti-graph" }
```

A graph is *nodes* (which make or change sound) joined by *wires*. This one has a node that writes
the same value on every sample, wired to a speaker, and it computes 64 samples in memory:

```rust
use tutti_graph::{
    AudioOutput, ChannelMap, Declaration, Graph, Io, Node, NodeKey, PrepareContext,
    PrepareError, Processor, Samples,
};

/// A node that writes the same value on every sample.
struct Constant(f32);

/// Its other half, which the audio thread calls.
struct ConstantProcessor {
    output: AudioOutput,
    value: f32,
}

impl Node<f32> for Constant {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let output = declaration.audio_output(ChannelMap::MONO);
        Ok((declaration, Box::new(ConstantProcessor { output, value: self.0 })))
    }
}

impl Processor<f32> for ConstantProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.audio_output(self.output).plane_mut(0).fill(self.value);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The graph, and the renderer that plays it.
    let parts = Graph::<f32>::builder().build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);

    // Add the node and a speaker, each under a key you choose, and wire them together.
    let (source, speaker) = (NodeKey::new(1), NodeKey::new(2));
    graph.add(source, Constant(0.5))?;
    graph.add_output(speaker, ChannelMap::MONO)?;
    graph.connect_audio(source, speaker)?;

    // Nothing changes for the listener until you commit the edits.
    graph.commit()?;

    // On the audio thread: compute 64 samples.
    let mut heard = Vec::new();
    renderer.render(Samples::new(64), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
    assert_eq!(heard, [0.5; 64]);
    Ok(())
}
```

The [documentation of `tutti-graph`](crates/tutti-graph/src/lib.rs) adds a second node, and changes the graph while it plays.

## The crates

Most programs need only the first.

### Using the graph

| Looking for | Use |
|---|---|
| Building a graph, changing it while it plays, rendering it | [`tutti-graph`](crates/tutti-graph) |
| Writing a node: an effect, an instrument or any audio processor | [`tutti-graph-node`](crates/tutti-graph-node) |
| Giving a node knobs that your program and other signals can turn | [`tutti-graph-controls`](crates/tutti-graph-controls) |
| Playing, stopping and moving through a song that the nodes follow | [`tutti-graph-transport`](crates/tutti-graph-transport) |
| Letting a node rest while it has nothing to play | [`tutti-graph-idle`](crates/tutti-graph-idle) |

### Parts under it

| Looking for | Use |
|---|---|
| A graph described as data, and the check that a plan for it is safe | [`tutti-graph-spec`](crates/tutti-graph-spec) |
| Turning a graph into a plan of what to compute and where | [`tutti-graph-plan`](crates/tutti-graph-plan) |
| Playing a plan on the audio thread | [`tutti-graph-render`](crates/tutti-graph-render) |
| A thread pool that runs tasks in order, for real-time work | [`tutti-graph-pool`](crates/tutti-graph-pool) |
| Memory set aside in advance for real-time use | [`tutti-graph-memory`](crates/tutti-graph-memory) |

## Good to know

Audio buffers come from [tutti-buffers](https://github.com/tutti-audio/tutti-buffers) and units such as sample rates from [tutti-units](https://github.com/tutti-audio/tutti-units). There is no device, file, MIDI port or plugin code here.

The exact rules of the graph are in [the reference](docs/reference/src/README.md). The crates are not on crates.io yet. All but `tutti-graph-idle` need the standard library, and `tutti-graph`, `tutti-graph-controls` and `tutti-graph-transport` need native 64-bit atomics.

Rust 1.100 or later; that minimum is raised only in a minor release. To work on this repository, see [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
