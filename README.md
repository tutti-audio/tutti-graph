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

A graph is *nodes* (which make or change sound) joined by *wires*. Here a source writes 1.0 on
every sample, a gain halves it, and 64 samples are rendered in memory:

```rust
use tutti_graph::{
    AudioInput, AudioOutput, ChannelMap, Declaration, Graph, Io, Node, NodeKey, Port,
    PrepareContext, PrepareError, Processor, Samples, Wire,
};

/// A source: the same value on every sample.
struct Constant(f32);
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

/// Multiplies its input by a number.
struct Gain(f32);
struct GainProcessor {
    input: AudioInput,
    output: AudioOutput,
    gain: f32,
}

impl Node<f32> for Gain {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let input = declaration.audio_input(ChannelMap::MONO);
        let output = declaration.audio_output(ChannelMap::MONO);
        let processor = GainProcessor { input, output, gain: self.0 };
        Ok((declaration, Box::new(processor)))
    }
}

impl Processor<f32> for GainProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let (inputs, mut outputs) = io.audio();
        let input = inputs.get(self.input);
        let mut output = outputs.get_mut(self.output);
        for (out, sample) in output.plane_mut(0).iter_mut().zip(input.plane(0)) {
            *out = sample * self.gain;
        }
    }
}

// The graph, and the renderer that plays it. No worker threads here.
let parts = Graph::<f32>::builder().workers(0).build()?;
let (mut graph, mut renderer) = (parts.graph, parts.renderer);

// Each node gets a key you choose. `add` returns the node's ports.
let (source, gain) = (NodeKey::new(1), NodeKey::new(2));
let [source_out] = graph.add(source, Constant(1.0))?.audio_outputs().indices()?;
let gain_ports = graph.add(gain, Gain(0.5))?;
let [gain_in] = gain_ports.audio_inputs().indices()?;
let [gain_out] = gain_ports.audio_outputs().indices()?;

// An *output* is where sound leaves the graph.
let speaker = graph.add_output(NodeKey::new(3), ChannelMap::MONO)?;
graph.connect(Wire::audio(Port::new(source, source_out), Port::new(gain, gain_in)))?;
graph.connect(Wire::audio(Port::new(gain, gain_out), speaker))?;

// Nothing changes for the listener until you commit the edits.
graph.commit()?;

// On the audio thread: render 64 samples. The closure gets each output's samples.
let mut heard = Vec::new();
renderer.render(Samples::new(64), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
assert_eq!(heard, [0.5; 64]);
# Ok::<(), Box<dyn std::error::Error>>(())
```

## The crates

Most programs need only the first.

### Using the graph

| Looking for | Use |
|---|---|
| Building a graph, changing it while it plays, rendering it | [`tutti-graph`](crates/tutti-graph) |
| Writing a node: an effect, an instrument or any audio processor | [`tutti-graph-node`](crates/tutti-graph-node) |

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

The exact rules of the graph are in [the reference](docs/reference/src/README.md). The crates are not on crates.io yet. They all need the standard library. All but `tutti-graph-node` also need native 64-bit atomics.

Rust 1.100 or later; that minimum is raised only in a minor release. To work on this repository, see [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
