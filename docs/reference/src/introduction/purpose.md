# 1.1 Purpose

<a id="s1-1"></a>

This page says what the graph is for and names its main parts. Each part has a chapter of its own later.

The tutti graph runs a directed acyclic graph of audio processors one block at a time on the audio thread, and lets
another thread change that graph while it runs. This reference specifies its boundaries, its model, its crates, its
requirements and its behaviour while it executes.

It is a specification of the graph and nothing around it: a session, a device layer, a plugin host, an undo store and a
file format are outside ([1.6](boundary.md#s1-6)).

The control side keeps a `Topology` of nodes, outputs and plain wires (level 1). A compiler of pure functions makes a
`Draft` whose `Program` is the dataflow graph of one block (level 2).

`Plan::verify` checks the draft against the graph, and is the only way to make a `Plan`.

The `Graph` builds an `Instance` from a plan and the handles that outlive instances ([D73](../model/delay-lines.md#d73))
and sends it through a one-slot swap; the audio side adopts it at the start of a block by exchanging one pointer,
executes the plan's tasks on a pool and publishes metrics.

A render is bit-identical at any thread count ([R33](../renderer/determinism.md#r33)).
