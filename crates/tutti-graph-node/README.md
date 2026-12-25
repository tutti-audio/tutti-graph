# tutti-graph-node

The node interface of the tutti audio graph: what a node implements, what it states and what it is given to render one block.

A node is a `Node<F>` on the control side. Its `prepare` is given a `PrepareContext`, builds the node's DSP for the context's `RenderConfig` (`cx.config()`: sample rate, largest block, realtime or offline) and returns, together, a `Declaration` and a `Processor<F>`. The declaration is the node's whole shape: the channel map of each audio port, the number of event inputs, the rate of each event output (its own, or relative to its inputs), the events each in-place event port may add and the processing latency. It is a plain value: each call that adds a port returns the port index (`AudioInput`, `AudioOutput`, `AudioInPlace`, `EventInput`, `EventOutput`, `EventInPlace`) of the port as it is added, and the graph checks the declaration when it accepts the node, refusing one with more than `MAX_PORTS_PER_KIND` ports of a kind, so an index reaches an `Io` only through a declaration that passed the check. The processor renders one block per `process` call through an `Io`: the node's audio views, its events (`Timed<Ump>`) and the one fact of time it is given, the output frame. An event output is written through an `EventWriter`, which refuses a push past the port's rate and gives the event back; the port's `RateLimiter` keeps the frames of its last events across blocks. A node may read whether an audio input is silent, mark an audio output silent and leave it unwritten, and report idle at the end of a call, naming with `Io::rest_audio` the value a channel then rests at when it is not zero, after which the renderer skips it while its inputs stay silent and its `wakes`, given the block's output frame and length, answers `false`; a node that reads cells of its own compares them there. A processor reads non-scalar state through an `arc_lend::Reader`, which `prepare` builds with `cx.reader(&publisher)`: that names the reader's cell, and the graph's `reclaim` frees the cell's old values.

```rust
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::{Declaration, Io, Node, PrepareContext, PrepareError, Processor};

/// Copies its stereo input to its stereo output.
struct Thru;

struct ThruProcessor;

impl<F: Float> Node<F> for Thru {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut declaration = Declaration::new();
        declaration.audio_input(ChannelMap::STEREO);
        declaration.audio_output(ChannelMap::STEREO);
        Ok((declaration, Box::new(ThruProcessor)))
    }
}

impl<F: Float> Processor<F> for ThruProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let (inputs, mut outputs) = io.audio();
        for ((_, input), (_, mut output)) in inputs.iter().zip(outputs.iter_mut()) {
            for (source, target) in input.iter().zip(output.iter_mut()) {
                target.copy_from_slice(source);
            }
        }
    }
}
```

A node that is removed while something it started is still going, as a note with no note-off yet, asks for a final call with `Declaration::set_final_call(releases)`: `Processor::end` is then called once, in one last block over the wires as they were, with room for `releases` events on each event port on top of its rate. When only an event wire out of it is removed, `Processor::release` writes to that wire alone.

A port index is a position in the declaration of the node that holds it and is resolved through that node's own table, with one bounds compare that is the same in every build. A panic in `process` is the renderer's to contain: it runs each call under a fuse.

The `testing` feature adds `testing::NodeRig`, which runs a node the way the renderer does (poisons the outputs, clears the event outputs, runs `process` under a fuse) so the tests of a node and of the crates above can check that a node follows the rules of `process`. `testing::prepare_alone` prepares a node outside a graph, for a test of its declaration or its refusal.

## Specification and guide

The rules this crate follows are in [The tutti-graph Reference](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/README.md): [The node interface](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/model/node-interface.md), [4.6 The node contract](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/requirements/node-contract.md), [4.8 Event rates](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/requirements/event-rates.md). How it is built and tested is in [The Contributor Guide](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/README.md): [The crates](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/crates/overview.md).

## Licence

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT licence](LICENSE-MIT) at your option.
