# 5.1 Edits

<a id="s5-1"></a>

| Edit | Result | Refusals |
|---|---|---|
| `add(key, Box<dyn Node<F>>)` | `Result<Declaration, AddError<F>>` | `Prepare(PrepareError, node)`, `Edit(EditError, node)` |
| `add_output(key, ChannelMap)` | `Result<Port<AudioInput>, EditError>` | `DuplicateNode` |
| `remove(key)` | `#[must_use] Result<(), EditError>` | `UnknownNode` |
| `connect(wire)` | `Result<(), EditError>` | `UnknownNode`, `UnknownPort`, `ChannelMismatch`, `DuplicateWire`, `Cycle` |
| `disconnect(wire)` | `Result<bool, EditError>` | `UnknownNode`, `UnknownPort` |

A refused call changes nothing. `add` refuses a key already taken before it prepares the node, then runs `prepare` under a fuse
takes the cells the node names (`Node::collect`,
[R17](../requirements/nodes-wires.md#r17)) under a fuse, and then `Topology::add_node`. `connect` raises `UnknownNode`, `UnknownPort`, `ChannelMismatch`, `DuplicateWire` and `Cycle` in
that order; the first that fails is the error. Sends and frees: `commit() -> Result<Generation, CommitError>`, `rebalance() ->
Result<Generation, CommitError>`, `reclaim()` and `reserve(bytes)` (D78, D77). Reads: `topology()`, `node_metrics(key) ->
Option<&NodeMetrics>`, `output_latency()` (the alignment of the plan last committed, D78), `is_running(generation)` ([D78](commit.md#d78))
and `workers_without_priority()`.

<a id="r97"></a>**R97.** When `add` refuses a node, every variant of `AddError` shall carry the `Box<dyn Node<F>>` back, as the house rule
asks of an owned item a refused push returns. A node refused with `Edit` after a successful `prepare` comes back as the
box that was passed; the processor `prepare` made is dropped on the control side.

*Test* (`tutti-graph`): `a_node_the_graph_refuses_comes_back_and_the_graph_is_unchanged`.

<a id="r48"></a>**R48.** A structural edit shall change the `Topology` at the call and take effect in the renderer at the first block after the
instance built from it is adopted. A removal is immediate: the node and its wires leave the graph at the call, the next
plan has no operation for them, and the processor returns to the control side in the replaced instance. The graph keeps
no dying wire, no leaving node and no fade.

*Test* (`spec`): `remove_drops_the_node_and_its_wires_and_reopens_what_they_blocked`; `removing_an_output_removes_its_wires`;
(`tutti-graph`): `an_edit_keeps_node_state_and_delay_contents_across_the_swap`.

<a id="r55"></a>**R55.** A refusal at a call shall leave the `Topology` equal as a value, no instance in flight changed and the running graph's
output unchanged.

*Test* (`spec`): `a_cycle_is_refused_and_the_topology_is_unchanged`; (`tutti-graph`):
`a_refused_edit_leaves_the_graph_and_nothing_to_commit`.

<a id="r76"></a>**R76.** All edits made between two commits shall take effect together at one block boundary: every edit changes the
`Topology` only and sends nothing; a commit compiles the whole graph into one plan and sends one instance; the renderer adopts
an instance whole before any task of the block. No block runs a partial set of the edits of one commit.

*Test* (`tutti-graph`): `the_audio_thread_renders_the_figure_across_commits_the_control_thread_makes_at_the_same_time`;
`an_edit_keeps_node_state_and_delay_contents_across_the_swap`.
