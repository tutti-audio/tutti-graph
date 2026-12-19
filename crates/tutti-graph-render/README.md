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
  publishes the instance's `Generation`, read with [`Metrics::adopted_generation`].
- **A delay line outlives the instances that use it.** `LineStorage` keeps each line's ring or list
  on the control side. A line that still fits keeps its ring and its contents; a longer one gets a
  larger ring that reads the frames before the swap from the old ring until no tap reaches them, so
  a tap returns its source's stream exactly for every frame the old ring had. A new line, or an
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
  values, is not written; its readers are given the silence buffer. A node that reported rest
  and whose inputs are all silent is not called.
- **A node that panics is fused.** Its fuse catches the panic, its outputs read silence from that
  block on, [`NodeMetrics::panicked`] turns true, and the panic is logged.
- **Nodes log with `tutti-rt-log`.** Each participant sets its thread's level from the graph's
  `MaxLevel` once per block and, after each call, moves the records the node logged into its
  channel, stamped with the node's key and the block's first frame. [`Control::log_receivers`] holds the
  channels.
- **A render is the same at any participant count:** the plan's order and the sums' order fix
  every result, bit for bit.

Delay lines are not built yet: [`Instance::new`] panics on a plan that has one.

[`Renderer`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.Renderer.html
[`Control`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.Control.html
[`Control::send`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.Control.html#method.send
[`Control::take_back`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.Control.html#method.take_back
[`Control::log_receivers`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.Control.html#method.logs
[`Instance::new`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.Instance.html#method.new
[`Instance::free`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.Instance.html#method.free
[`Metrics::adopted_generation`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.Metrics.html#method.adopted
[`NodeMetrics::panicked`]: https://docs.rs/tutti-graph-render/latest/tutti_graph_render/struct.NodeMetrics.html#method.panicked
