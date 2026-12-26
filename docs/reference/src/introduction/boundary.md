# 1.6 Session, graph and node boundary

<a id="s1-6"></a>

This page answers who is responsible for what: the *session* (your application's layer above the graph), the graph or a
node. Read it when a feature you want is not in the graph's API.

A crossfade between two sources, for example, is built by the session from two gain nodes, a mixer and edits. The graph
only keeps the wires and sums them.

| Concern | Session | Graph | Node |
|---|---|---|---|
| What exists | Declares nodes and wires; allocates and persists every `NodeKey`; diffs against the last patch | Keeps the checked model; refuses a call that names a missing node or port | States what it is: a `Declaration` |
| Building a node | Builds it from a declaration; owns its `Param` cells, publishers and readers | Takes a key and a node; runs `prepare` under a fuse | Builds its DSP and processor in `prepare` |
| Wiring | Builds declick, crossfade, edge gain, mix, bypass and mute from gain and mix nodes and edits; places a fold node where two maps differ; composes a feedback pair | Keeps plain wires; sums, delays and aligns; refuses unequal maps and cycles | Never sees a wire |
| Values | `set` and `get`; writes a node's `Param` cells itself | Carries no value | Reads and smooths its own cells |
| Outputs and device | Routes outputs onto device channels; hands `render` a callback's frames, of any number; converts; feeds a second device through a tap | Renders the frames it is given in blocks of at most `μ` that its own loop makes; exposes each output's values after each block ([R87](../renderer/block.md#r87)) | Never sees a device |
| Observation and injection | Places tap, meter, recorder and inlet nodes and reads or fills their rings | None | A tap node writes a ring it owns; an inlet node drains one |
| Counters and logs | Reads a node's counters; reads the log records and chooses what becomes of them | Moves each node's log records into its participant's ring; the app reads them as values from the `LogDrain` ([R128](../renderer/panics-logs.md#r128) to [R130](../renderer/panics-logs.md#r130)) | Owns its counters ([R85](../requirements/node-contract.md#r85)); logs with `tutti-rt-log`'s macros ([R128](../renderer/panics-logs.md#r128)) |
| Time | The device and rate; transport, tempo and loop published as state | Renders the blocks it is given | Reads `Io::output_frame` and the published state at that frame ([R46](../requirements/node-contract.md#r46)) |
| Threads, persistence, undo, files, export | Its own threads, passed as a spawn handler; all the rest | Its workers only: started, named and joined by default, none with a spawn handler ([D76](../graph/overview.md#d76)) | Node state is the session's to save |

The graph library is not a DSP library, a buffer library, a plugin host, a device layer, an undo store or a file format.
It has no `save(path)`, no format crate and no thread but its workers ([D76](../graph/overview.md#d76)).

Behaviours built outside it (declick, crossfade, bypass, taps, meters, recorders, inlets, feedback through a ring pair,
MIDI bridges, idle skipping, ring-out) rely on [R12](../requirements/nodes-wires.md#r12),
[R16](../requirements/nodes-wires.md#r16), [R48](../graph/edits.md#r48), [R59](../requirements/nodes-wires.md#r59),
[R74](../requirements/compiler.md#r74) to [R77](../renderer/block.md#r77), [R79](../requirements/node-contract.md#r79),
[R87](../renderer/block.md#r87), the timing ([2.2](../model/timing.md#s2-2)) and the output frame
([D48](../model/node-interface.md#d48)), and add no operation to the renderer, no field to the `Topology` and no rule to
the compiler.

A behaviour that would need one is a defect in [R72](minimality.md#r72).

A feedback pair shares one carrier whose result does not depend on which node runs first
([R59](../requirements/nodes-wires.md#r59)): its ring holds exactly `D ≥ μ` frames at the start of every block, so
either order, or both at once, reads the same frames.
