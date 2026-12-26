# tutti-graph-node

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-graph/blob/main/Cargo.toml)
[![CI](https://github.com/tutti-audio/tutti-graph/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-graph/actions/workflows/ci.yml)

Write your own sound generator or effect, and plug it into a tutti audio graph.

- Read and write audio on any number of ports.
- Receive and send MIDI events, on the exact frame.
- Declare latency, so that the graph keeps other sounds in step.
- Rest while there is nothing to play.
- Test a node on its own, without a graph or a sound card.

To build and run a graph, start from [`tutti-graph`](https://github.com/tutti-audio/tutti-graph/tree/main/crates/tutti-graph). It re-exports the types of this crate.

## Example

```toml
[dependencies]
tutti-graph-node = { git = "https://github.com/tutti-audio/tutti-graph" }
tutti-buffers = { git = "https://github.com/tutti-audio/tutti-buffers", rev = "c7a169b9d93cc75959d4bd389025eefb3ce7f18a" }
tutti-units = { git = "https://github.com/tutti-audio/tutti-units", rev = "3c1b1b05e59207b4966eac702d26c956ed9b8d39" }

[dev-dependencies]
tutti-graph-node = { git = "https://github.com/tutti-audio/tutti-graph", features = ["testing"] }
```

Each `rev` must be the one in tutti-graph's [`Cargo.toml`](https://github.com/tutti-audio/tutti-graph/blob/main/Cargo.toml), or Cargo builds two copies of a crate whose types do not match.

A node that multiplies its input by a number, and a check that it does. The check uses the `testing` feature:

```rust
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::{Declaration, Io, Node, PrepareContext, PrepareError, Processor};
use tutti_units::Real;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{Alignment, Arrival, OutputFrame, RenderConfig};
use tutti_units::{Frame, Samples};

struct Gain(f64);

struct GainProcessor<F> {
    gain: F,
}

impl<F: Float> Node<F> for Gain {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut declaration = Declaration::new();
        declaration.audio_input(ChannelMap::STEREO);
        declaration.audio_output(ChannelMap::STEREO);
        let gain = F::from_design(self.0);
        Ok((declaration, Box::new(GainProcessor { gain })))
    }
}

impl<F: Float> Processor<F> for GainProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (inputs, mut outputs) = io.audio();
        // Each port, then each channel (a "plane") of it, then each sample.
        for ((_, input), (_, mut output)) in inputs.iter().zip(outputs.iter_mut()) {
            for (from, to) in input.iter().zip(output.iter_mut()) {
                for (x, y) in from.iter().zip(to.iter_mut()) {
                    *y = *x * self.gain;
                }
            }
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut rig = NodeRig::<f32>::prepare(&mut Gain(0.5), RenderConfig::default())?;
    let [input] = rig.declaration().audio_inputs().indices()?;
    let [output] = rig.declaration().audio_outputs().indices()?;
    rig.audio_input_mut(input).plane_mut(0).fill(1.0);
    rig.audio_input_mut(input).plane_mut(1).fill(-1.0);

    // Where the block sits in time. Zero everywhere: the start of a graph with no latency.
    let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
    rig.run(Samples::new(4), start)?;
    assert_eq!(rig.audio_output(output).plane(0), [0.5; 4]);
    assert_eq!(rig.audio_output(output).plane(1), [-0.5; 4]);
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-graph/blob/main/crates/tutti-graph-node/src/lib.rs) goes on to add a parameter, events, latency and tail. Build it with `cargo doc --open --all-features -p tutti-graph-node`.

The rules a node follows are numbered in [The tutti-graph Reference](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/README.md), and [The Contributor Guide](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/README.md) says how it is built. It needs Rust 1.100 or later.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
