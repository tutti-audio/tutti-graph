# tutti-graph-contract

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-graph/blob/main/Cargo.toml)
[![CI](https://github.com/tutti-audio/tutti-graph/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-graph/actions/workflows/ci.yml)

Test that your sound generator or effect keeps the rules of a tutti audio graph.

A graph relies on rules the compiler cannot check. A node that breaks one is heard: clicks,
another sound leaking in, a note that hangs. This crate runs your node the way a graph does, in a
test, and says which rule it broke and where.

- Writes every output sample, and allocates nothing.
- Sounds the same however the stream is cut into blocks.
- Delays by the latency it declares.
- Loses nothing when it is skipped while it has nothing to do.
- Wakes when one of its knobs is turned.
- Ends the notes it started when it is removed.
- Sounds again after a sample that is not a number.

## Example

```toml
[dev-dependencies]
tutti-graph-contract = { git = "https://github.com/tutti-audio/tutti-graph" }
tutti-graph-node = { git = "https://github.com/tutti-audio/tutti-graph" }
```

A node and its test, whole, as `tests/contract.rs`:

```rust
use tutti_graph_contract::{Counting, Instance, LatencyBy, Shape, check_node};
use tutti_graph_node::tutti_buffers::ChannelMap;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Half the level.
struct Gain;

struct GainProcessor {
    input: AudioInput,
    output: AudioOutput,
}

impl Node<f32> for Gain {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.audio_input(ChannelMap::MONO);
        let output = ports.audio_output(ChannelMap::MONO);
        Ok((ports, Box::new(GainProcessor { input, output })))
    }
}

impl Processor<f32> for GainProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let mut block = io.audio_block(self.input, self.output);
        let (input, mut output) = block.split();
        for (y, x) in output.plane_mut(0).iter_mut().zip(input.plane(0)) {
            *y = x * 0.5;
        }
    }
}

#[test]
fn my_gain_keeps_the_rules() {
    // One audio input that carries sound, and no control input.
    let shape = Shape {
        signals: 1,
        controls: 0,
    };
    let report = check_node(shape, LatencyBy::Onset, || Instance::new(Gain))
        .run()
        .unwrap_or_else(|failure| panic!("{failure}"));
    println!("{report:?}");
}
```

The crate's documentation has a node with a knob and events too, what a check can and cannot
see, and the list of rules with a function for each.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
