# tutti-graph

The control half of a tutti audio graph. A [`Graph`] holds the nodes and wires an app wants;
each commit compiles them into a verified plan and hands it to the [`Renderer`], which runs on the
audio thread and adopts it at the start of a block, without stopping the audio.

- **Edits change the topology; a commit sends it.** `add`, `add_output`, `remove`, `connect` and
  `disconnect` change the graph at the call and send nothing; a refused edit changes nothing, and
  a node `add` refuses comes back in the error. [`Graph::commit`] compiles the whole graph, verifies
  the plan and sends it, so every edit between two commits takes effect at one block boundary.
  With no edit it sends nothing.
- **A commit returns a ticket.** [`Graph::is_adopted`] reads whether the renderer runs that plan
  yet, and [`Graph::latency`] reads the plan's latency at once. Nothing waits: at most one commit is
  on its way, and another before it is adopted is refused by name, its edits kept for the next.
- **Memory is freed when the app says.** The renderer never frees; it gives back what it replaced.
  [`Graph::collect`] frees it, with the delay lines nothing reads and the arenas past the memory
  capacity. An app calls it now and then, as once per frame.
- **The memory grows as a `Vec` does, under an optional cap.** With a memory limit, a commit whose
  plan does not fit is refused by name and the running plan stays.
- **An edit loses no event and delivers none twice.** A wire a commit disconnects, or whose length
  it changes, retires: it still delivers what was sent over it, and its rate still counts where it
  ends, until those events have left the graph. A wire delivers only what was sent while it was
  there.
- **The order of the tasks follows the time each node takes,** and [`Graph::rebalance`] sorts
  them again as those times change. The order shares the work among the threads and never changes
  a sample.
- **The log drains apart.** The builder returns a [`LogDrain`]: an app drains it on a timer or a
  thread of its own, and each record reaches its `tracing` subscriber as an event, at the level
  `tracing` wants.
- **The builder starts the workers,** each asking for real-time priority, unless given a spawn
  handler.

```rust
use tutti_graph::{ChannelMap, Declaration, Graph, Io, Latency, MaxBlock, Node, NodeKey, Port};
use tutti_graph::{PrepareError, Processor, RenderConfig, SampleRate, Samples, Wire};

/// A node that writes one value on every frame.
struct Constant(f32);

impl Node<f32> for Constant {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let declaration = Declaration::new(Latency::new(Samples::ZERO).unwrap())
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [out] = declaration.audio_outputs().indices()?;
        let value = self.0;
        let processor = move |io: &mut Io<'_, '_, f32>| {
            let (_, mut outputs) = io.audio();
            outputs.get_mut(out).plane_mut(0).fill(value);
        };
        Ok((declaration, Box::new(Fill(processor))))
    }
}

struct Fill<P>(P);

impl<P: FnMut(&mut Io<'_, '_, f32>) + Send> Processor<f32> for Fill<P> {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        (self.0)(io);
    }
}

let config = RenderConfig::new(SampleRate::HZ_48000, MaxBlock::new(Samples::new(64)).unwrap());
let (mut graph, mut renderer, _log) = Graph::<f32>::builder().workers(0).build(config)?;

// Edit, then commit: the edits take effect together at one block boundary.
let source = NodeKey::new(1);
let declaration = graph.add(source, Box::new(Constant(0.5))).map_err(|error| error.to_string())?;
let [out] = declaration.audio_outputs().indices()?;
let speaker = graph.add_output(NodeKey::new(2), ChannelMap::MONO)?;
graph.connect(Wire::audio(Port::new(source, out), speaker))?;
let ticket = graph.commit()?;

// On the audio thread: each block, the renderer lends every output's frames.
let mut heard = Vec::new();
renderer.render(Samples::new(64), |_, _, planes| heard.extend_from_slice(planes.plane(0)));
assert!(graph.is_adopted(ticket));
assert!(heard.iter().all(|&x| x == 0.5));

// Now and then on the control side: free what the renderer let go of.
graph.collect();
# Ok::<(), Box<dyn std::error::Error>>(())
```

[`Graph`]: https://docs.rs/tutti-graph/latest/tutti_graph/struct.Graph.html
[`Renderer`]: https://docs.rs/tutti-graph/latest/tutti_graph/struct.Renderer.html
[`LogDrain`]: https://docs.rs/tutti-graph/latest/tutti_graph/struct.LogDrain.html
[`Graph::commit`]: https://docs.rs/tutti-graph/latest/tutti_graph/struct.Graph.html#method.commit
[`Graph::is_adopted`]: https://docs.rs/tutti-graph/latest/tutti_graph/struct.Graph.html#method.is_adopted
[`Graph::latency`]: https://docs.rs/tutti-graph/latest/tutti_graph/struct.Graph.html#method.latency
[`Graph::collect`]: https://docs.rs/tutti-graph/latest/tutti_graph/struct.Graph.html#method.collect
[`Graph::rebalance`]: https://docs.rs/tutti-graph/latest/tutti_graph/struct.Graph.html#method.rebalance
