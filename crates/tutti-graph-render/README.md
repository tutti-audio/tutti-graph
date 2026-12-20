# tutti-graph-render

The audio half of a tutti graph. A [`Renderer`] runs a verified plan block by block over a
`tutti-graph-pool` thread pool; [`Control`] is the control side's end of it.

- **An instance is built on the control side.** [`Instance::new`] takes a `Plan` that
  `tutti-graph-spec`'s verifier accepted, places its values in two ranges of a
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
  and whose inputs are all silent is not called.
- **A node that panics is fused.** Its fuse catches the panic, its outputs read silence from that
  block on, [`NodeMetrics::has_panicked`] turns true, and the panic is logged.
- **Nodes log with `tutti-rt-log`.** Each participant sets its thread's level once per block and,
  after each call, moves the records the node logged into its ring, stamped with the node's key and
  the block's first frame. [`LogDrain`], made with the renderer, empties the rings on a control
  thread into `tracing`, and sets the level to the one `tracing` wants.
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

The rules this crate follows are in [The tutti-graph Reference](../../docs/reference/src/README.md): [6.1 The link](../../docs/reference/src/renderer/link.md), [6.3 One block](../../docs/reference/src/renderer/block.md), [6.4 Delay lines](../../docs/reference/src/renderer/delay-lines.md), [4.7 The audio thread](../../docs/reference/src/requirements/audio-thread.md). How it is built and tested is in [The Contributor Guide](../../docs/dev-guide/src/README.md): [The crates](../../docs/dev-guide/src/crates/overview.md), [How to test](../../docs/dev-guide/src/testing.md).

