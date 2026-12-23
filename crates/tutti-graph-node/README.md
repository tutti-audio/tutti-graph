# tutti-graph-node

The node interface of the tutti audio graph: what a node implements, what it states and what it is given to render one block.

A node is a `Node<F>` on the control side. Its `prepare` builds the node's DSP for a `RenderConfig` (sample rate, largest block, realtime or offline) and returns, together, a `Declaration` and a `Processor<F>`. The declaration is the node's whole shape: the channel map of each audio port, the number of event inputs, the rate of each event output (its own, or relative to its inputs), the events each in-place event port may add and the processing latency. It is a plain value: each call that adds a port returns the port index (`AudioInput`, `AudioOutput`, `AudioInPlace`, `EventInput`, `EventOutput`, `EventInPlace`) of the port as it is added, and the graph checks the declaration when it accepts the node, refusing one with more than `MAX_PORTS_PER_KIND` ports of a kind, so an index reaches an `Io` only through a declaration that passed the check. The processor renders one block per `process` call through an `Io`: the node's audio views, its events (`Timed<Ump>`) and the one fact of time it is given, the output frame. An event output is written through an `EventWriter`, which refuses a push past the port's rate and gives the event back; the port's `RateLimiter` keeps the frames of its last events across blocks. A node may read whether an audio input is silent, mark an audio output silent and leave it unwritten, and report idle at the end of a call, after which the renderer skips it while its inputs stay silent and its `wakes` answers `false`; a node that reads cells of its own compares them there.

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::{Declaration, FixedRate};
use tutti_units::Latency;

let mut declaration = Declaration::new();
let input = declaration.audio_input(ChannelMap::STEREO);
let output = declaration.audio_output(ChannelMap::STEREO);
declaration.event_input();
declaration.event_output(FixedRate::new(256).unwrap());
```

A port index is a position in the declaration of the node that holds it and is resolved through that node's own table, with one bounds compare that is the same in every build. A panic in `process` is the renderer's to contain: it runs each call under a fuse.

The `testing` feature adds `testing::NodeRig`, which runs a node the way the renderer does (poisons the outputs, clears the event outputs, runs `process` under a fuse) so the tests of a node and of the crates above can check that a node follows the rules of `process`.

## Specification and guide

The rules this crate follows are in [The tutti-graph Reference](../../docs/reference/src/README.md): [The node interface](../../docs/reference/src/model/node-interface.md), [4.6 The node contract](../../docs/reference/src/requirements/node-contract.md), [4.8 Event rates](../../docs/reference/src/requirements/event-rates.md). How it is built and tested is in [The Contributor Guide](../../docs/dev-guide/src/README.md): [The crates](../../docs/dev-guide/src/crates/overview.md).

## Licence

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT licence](LICENSE-MIT) at your option.
