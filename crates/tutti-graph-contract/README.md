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

## Example

```toml
[dev-dependencies]
tutti-graph-contract = { git = "https://github.com/tutti-audio/tutti-graph" }
```

In a test of your node:

```rust,ignore
use tutti_graph_contract::{Counting, Instance, LatencyBy, Shape, check_node};

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn my_gain_keeps_the_rules() {
    // One audio input that carries sound, and no control input.
    let shape = Shape { signals: 1, controls: 0 };
    let report = check_node(shape, LatencyBy::Onset, || Instance::new(Gain::new(0.5)))
        .run()
        .unwrap_or_else(|failure| panic!("{failure}"));
    println!("{report:?}");
}
```

The crate's documentation has the same example complete, a node with a knob and events, and the
list of rules with a function for each.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.
