# 2.1 The graph

<a id="s2-1"></a>

This chapter defines what a graph is: nodes, outputs and wires, and nothing else. Every later chapter is stated in these
terms.

The [diamond](diamond.md) is one: four nodes and an output joined by six wires. One node has two wires into one input port,
and the graph sums them.

Frames are natural numbers. `Σ = {audio, event}`; a symbol with a subscript σ exists once per signal.

<a id="d1"></a>**D1 Topology.** `G = (V, O, E)` with the declarations. `V` is the set of nodes, `O` the set of outputs,
`V ∩ O = ∅` and `N = V ⊔ O`; `E = E_audio ⊔ E_event` is the set of wires.

It is acyclic and holds structure only: no gain, range, fade, mode, delay or limit. In the crate it is `Topology`, valid
by construction ([R88](../requirements/nodes-wires.md#r88)). `Topology::new()` takes no argument.

<a id="d2"></a>**D2 Node.** A processor with ports: a `Node` on the control side, a `Processor` on the audio side. Its key `k ∈ K`
is a `NodeKey(u64)` that the caller supplies and that is unique in `G` ([R68](../requirements/nodes-wires.md#r68)).

<a id="d4"></a>**D4 Port.** A named attachment point `(n, i)` with `i` its position in the Declaration's list for its kind. Four
kinds: audio input, audio output, event input, event output. `In_σ` and `Out_σ` are the sets of input and output
ports of signal σ. Each node has at most 64 ports of one kind on one side ([R8](../requirements/nodes-wires.md#r8)).

<a id="d5"></a>**D5 ChannelMap.** `tutti_buffers::ChannelMap`: a speaker layout, an ambisonic order or a discrete
channel count. Its width is `|ω|`.

An audio port `p` has a map `ω(p)`; an event output port has a rate `κ(p)`, at most that many events in any `μ` frames
([D72](delay-lines.md#d72)); an event input has no size of its own, its rate is the sum of its sources' rates.

A node's latency `λ(n)` is in frames.

<a id="d7"></a>**D7 Wire.** `Wire::Audio { from, to }` or `Wire::Event { from, to }`, from an output port to an input
port of the same signal. An audio wire `(p, q)` needs `ω(p) = ω(q)`, the same map and not just the same width
([R11](../requirements/nodes-wires.md#r11)).

The relation `u → v`, "some wire goes from a port of `u` to a port of `v`", has no cycle
([R14](../requirements/nodes-wires.md#r14)).

`src(q)` is the sequence of wires into input port `q` ordered by source port `(node key, port index)`; `k(q) = |src(q)|`;
a port with `k(q) ≥ 2` is a **summed port**. Several sources into one port sum, and a node never sums
([R12](../requirements/nodes-wires.md#r12)).

<a id="d8"></a>**D8 Output.** An element of `O`: a key in the key space of nodes with one `ChannelMap`, one audio input port, no
other port and latency 0. It is reached by ordinary audio wires; an event wire to it is refused (`UnknownPort`).
The app reads its value after each render ([R87](../renderer/block.md#r87)).

<a id="d56"></a>**D56 Block.** A block is the frames of one pass of the renderer's loop: `ν` frames, `1 ≤ ν ≤ μ`, where
`μ` is the largest block (`RenderConfig::max_block`). One render call of any number of frames is a sequence of blocks of
`min(remaining, μ)` frames ([R32](../renderer/block.md#r32)).

The frame number counts frames from the renderer's first frame and starts a block at `φ`; an edit never resets it.

**Constants.** `MAX_PORTS_PER_KIND = 64`. A declared absolute rate is a `FixedRate`, a range-checked count from 0 to 1
048 576 (2^20) events. That range bounds one declaration and no other size: a sum, a delay, a line and a relative rate
have no ceiling of their own ([R141](../requirements/event-rates.md#r141)).

A latency is a `tutti_units::Latency`, range-checked to at most 2^32 − 1 frames
([R142](../requirements/timing-lines.md#r142)).

The graph's own checks are structural: ports exist, channel maps agree, no duplicate wire, no cycle.
