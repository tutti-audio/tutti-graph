# tutti-graph-render

The audio half of a tutti graph. A [`Renderer`] runs a verified plan block by block over a
`tutti-graph-pool` thread pool; [`Control`] is the control side's end of it.

```rust
use std::collections::BTreeMap;
use tutti_buffers::{ChannelMap, MaxBlock};
use tutti_graph_memory::Memory;
use tutti_graph_node::{AudioOutput, Declaration, Io, Processor, RenderConfig, RenderMode};
use tutti_graph_plan::{Weights, compile};
use tutti_graph_pool::ThreadPoolBuilder;
use tutti_graph_render::{Instance, LineStorage, NodeState, Renderer};
use tutti_graph_spec::{Lifetimes, NodeKey, Port, Topology, Wire};
use tutti_rt_seqlock::Generation;
use tutti_units::Samples;

/// Writes `1.0` to its one output.
struct Ones(AudioOutput);

impl Processor<f32> for Ones {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        for plane in io.audio_output(self.0).iter_mut() {
            plane.fill(1.0);
        }
    }
}

// The control side: a source wired to an output, compiled, and built into an instance.
let mut topology = Topology::new();
let mut source = Declaration::new();
let out = source.audio_output(ChannelMap::MONO);
topology.add_node(NodeKey::new(1), source.clone())?;
let sink = topology.add_output(NodeKey::new(2), ChannelMap::MONO)?;
topology.connect(Wire::audio(Port::new(NodeKey::new(1), out), sink))?;

let (state, _metrics) = NodeState::new(Box::new(Ones(out)), &source);
let nodes = BTreeMap::from([(NodeKey::new(1), state.into_handle())]);
let config = RenderConfig::new(
    RenderConfig::DEFAULT_SAMPLE_RATE,
    MaxBlock::new(Samples::new(64)).expect("not zero"),
    RenderMode::Realtime,
);
// A pool with no worker renders on the calling thread.
let pool = ThreadPoolBuilder::new().build()?;
let (mut renderer, mut control, _log) = Renderer::new(pool, config, 64);

// An instance is built for the blocks of the renderer it is sent to.
let (mut memory, mut lines) = (Memory::new(), LineStorage::new());
let plan = compile(&topology, &Lifetimes::new(), &Weights::default())?;
let instance = Instance::new(plan, &control, &nodes, &mut lines, &mut memory, Generation::new(1))?;
assert!(control.send(Box::new(instance)).is_ok());

// The audio side.
let mut frames = 0;
renderer.render(Samples::new(64), |_, _, planes| {
    frames += planes.iter().flatten().filter(|&&sample| sample == 1.0).count();
});
assert_eq!(frames, 64);
# Ok::<(), Box<dyn std::error::Error>>(())
```

- **An instance is built on the control side.** [`Instance::new`] takes a `Plan` that
  `tutti-graph-spec`'s verifier accepted and the [`Control`] it will be sent through, whose renderer
  sets the length of every block; it places its values in two ranges of a
  `tutti-graph-memory` `Memory`, builds the pool's schedule from the plan's task graph, and
  resolves every operation to the ranges, cells and node states it touches. The audio thread
  looks nothing up.
- **The renderer adopts an instance at the start of a block.** [`Control::send`] hands it over;
  the renderer gives the one it replaces back through [`Control::take_back`], whole, and the
  control side frees its ranges with [`Instance::free`]. Once the renderer runs an instance it
  publishes the instance's `Generation`, read with [`Metrics::running_generation`].
- **A delay line outlives the instances that use it.** `LineStorage` keeps each line's ring or list
  on the control side. A line that still fits keeps its ring and its contents; a longer one gets a
  larger ring that reads the frames before the swap from the old ring until no delay reaches them, so
  a delay returns its source's stream exactly for every frame the old ring had. A new line, or an
  audio line of a new width, starts silent. A replaced ring is freed by `LineStorage::reclaim` once
  nothing holds it, never on the audio thread.
- **An event port's rate spans the swap.** Each event source's ring is checked against the plan's
  push limit and is as large as the port's value, and at adoption the renderer copies into it the
  frames the same node's port kept in the instance it replaces. A node new to the plan starts
  empty. So a source never emits its rate on each side of a swap inside one window.
- **Nothing on the audio thread allocates, frees, locks or waits.** A call's port tables are
  on the stack, a value's memory is borrowed by range, and a node's state is a cell that one
  participant enters at a time.
- **Silence is a state, not a buffer of zeros.** A value a node marks silent, or a sum of silent
  values, is not written; its readers are given the silence buffer. A node that reported idle
  and whose inputs are all silent is not called, and gives no event. A debug build checks a
  report made over sound, and every report of a node with an event output or in-place event port:
  it calls the node once more before the first skip, discards the events of that call, and counts
  and logs a node that writes sound or gives an event then ([`NodeMetrics::idle_breaches`]).
- **A node that panics is fused.** Its fuse catches the panic, its outputs read silence from that
  block on, [`NodeMetrics::has_panicked`] turns true, and the panic is logged.
- **Nodes log with `tutti-rt-log`.** Each participant sets its thread's level once per block and,
  after each call, moves the records the node logged into its ring, stamped with the node's key and
  the block's first frame. [`LogDrain`], made with the renderer, empties the rings on a control
  thread as values, and sets the level the audio thread logs at.
- **A render is the same at any participant count:** the plan's order and the sums' order fix
  every result, bit for bit.

[`Renderer`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.Renderer.html
[`Control`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.Control.html
[`Control::send`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.Control.html#method.send
[`Control::take_back`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.Control.html#method.take_back
[`LogDrain`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.LogDrain.html
[`Instance::new`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.Instance.html#method.new
[`Instance::free`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.Instance.html#method.free
[`Metrics::running_generation`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.Metrics.html#method.running_generation
[`NodeMetrics::has_panicked`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.NodeMetrics.html#method.has_panicked

## Specification and guide

The rules this crate follows are in [The tutti-graph Reference](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/README.md): [6.1 The link](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/renderer/link.md), [6.3 One block](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/renderer/block.md), [6.4 Delay lines](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/renderer/delay-lines.md), [4.7 The audio thread](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/requirements/audio-thread.md). How it is built and tested is in [The Contributor Guide](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/README.md): [The crates](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/crates/overview.md), [How to test](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/testing.md).

