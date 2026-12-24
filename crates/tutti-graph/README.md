# tutti-graph

The control half of a tutti audio graph. A [`Graph`] holds the nodes and wires an app wants;
each commit compiles them into a verified plan and hands it to the [`Renderer`], which runs on the
audio thread and adopts it at the start of a block, without stopping the audio.

- **Edits change the topology; a commit sends it.** `add`, `add_output`, `remove`, `connect` and
  `disconnect` change the graph at the call and send nothing; a refused edit changes nothing, and
  a node `add` refuses comes back in the error. [`Graph::commit`] compiles the whole graph, verifies
  the plan and sends it, so every edit between two commits takes effect at one block boundary.
  With no edit it sends nothing.
- **A commit returns a ticket.** [`Graph::is_running`] reads whether the renderer runs that plan
  yet, and [`Graph::output_latency`] reads the plan's latency at once. Nothing waits: at most one commit is
  on its way, and another before it is adopted is refused by name, its edits kept for the next.
- **Memory is freed when the app says.** The renderer never frees; it gives back what it replaced.
  [`Graph::reclaim`] frees it, with the delay lines nothing reads, the old values of the
  `arc_lend` cells the nodes named in `prepare` and the arenas past the memory capacity. An app calls it now and then, as once per frame.
- **The memory grows as a `Vec` does, under an optional cap.** With a memory limit, a commit whose
  plan does not fit is refused by name and the running plan stays.
- **An edit loses no event and delivers none twice.** A wire a commit disconnects, or whose length
  it changes, drains: it still delivers what was sent over it, and its rate still counts where it
  ends, until those events have left the graph. A wire delivers only what was sent while it was
  there.
- **The order of the tasks follows the time each node takes,** and [`Graph::rebalance`] sorts
  them again as those times change. The order shares the work among the threads and never changes
  a sample.
- **The log is read apart.** The builder returns a [`LogDrain`]: an app reads the records nodes
  logged from it, as values, on a timer or a thread of its own, at the level it sets (warnings and
  errors unless it does). The library logs nothing itself.
- **The builder starts the workers,** each asking for real-time priority, unless given a spawn
  handler.

```rust
use tutti_graph::{AudioOutput, ChannelMap, Declaration, Graph, Io, MaxBlock, Node, NodeKey, Port};
use tutti_graph::{PrepareContext, PrepareError, Processor, Samples, Wire};

/// A node that writes one value on every frame.
struct Constant(f32);

struct ConstantProcessor(AudioOutput, f32);

impl Node<f32> for Constant {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        Ok((declaration, Box::new(ConstantProcessor(out, self.0))))
    }
}

impl Processor<f32> for ConstantProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.audio_output(self.0).plane_mut(0).fill(self.1);
    }
}

let parts = Graph::<f32>::builder()
    .max_block(MaxBlock::new(Samples::new(64)).unwrap())
    .workers(0)
    .build()?;
let (mut graph, mut renderer) = (parts.graph, parts.renderer);

// Edit, then commit: the edits take effect together at one block boundary.
let source = NodeKey::new(1);
let declaration = graph.add(source, Constant(0.5)).map_err(|error| error.to_string())?;
let [out] = declaration.audio_outputs().indices()?;
let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
graph.connect(Wire::audio(Port::new(source, out), speaker))?;
let ticket = graph.commit()?;

// On the audio thread: each block, the renderer lends every output's frames.
let mut heard = Vec::new();
renderer.render(Samples::new(64), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
assert!(graph.is_running(ticket));
assert!(heard.iter().all(|&x| x == 0.5));

// Now and then on the control side: free what the renderer let go of.
graph.reclaim();
# Ok::<(), Box<dyn std::error::Error>>(())
```

[`Graph`]: https://docs.rs/tutti-graph/latest/tutti_graph/struct.Graph.html
[`Renderer`]: https://docs.rs/tutti-graph/latest/tutti_graph/struct.Renderer.html
[`LogDrain`]: https://docs.rs/tutti-graph/latest/tutti_graph/struct.LogDrain.html
[`Graph::commit`]: https://docs.rs/tutti-graph/latest/tutti_graph/struct.Graph.html#method.commit
[`Graph::is_running`]: https://docs.rs/tutti-graph/latest/tutti_graph/struct.Graph.html#method.is_running
[`Graph::output_latency`]: https://docs.rs/tutti-graph/latest/tutti_graph/struct.Graph.html#method.output_latency
[`Graph::reclaim`]: https://docs.rs/tutti-graph/latest/tutti_graph/struct.Graph.html#method.reclaim
[`Graph::rebalance`]: https://docs.rs/tutti-graph/latest/tutti_graph/struct.Graph.html#method.rebalance

## Specification and guide

The rules this crate follows are in [The tutti-graph Reference](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/README.md): [5. The `Graph`](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/graph/overview.md), [5.1 Edits](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/graph/edits.md), [5.3 Commit, swap and reuse](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/graph/commit.md). How it is built and tested is in [The Contributor Guide](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/README.md): [The crates](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/crates/overview.md), [How to test](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/testing.md).

