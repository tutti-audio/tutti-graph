# tutti-graph-spec

The description of a tutti audio graph and its compiled plan, as plain data with a verifier.

The crate has three objects, each a plain graph-theory structure:

| Object | Is | Vertices | Edges | Made by |
|---|---|---|---|---|
| `Graph` | the graph the caller builds | nodes | wires between ports | the caller, through its edits |
| `Program` | the dataflow graph of one block | ops | one edge `(writer, reader)` for each read of a value | a compiler |
| `Plan` | a `Draft` (a program with its buffers, stages and alignment) the verifier accepted | | | `Plan::verify` |

## The graph

A `Graph` is the structure of a graph: the nodes with their declarations, the outputs with their channel maps, and the audio and event wires. A `Wire` joins an output port to an input port of one signal, as the variant `Wire::Audio` or `Wire::Event`, so an audio output cannot be wired to an event input. Its fields are private and only its edits (`add_node`, `add_output`, `remove`, `connect`, `disconnect`) change it, so every `Graph` is valid: keys are unique, every wire joins two existing ports of equal channel maps, and the wires form no cycle. A refused edit changes nothing. One latency budget, `MAX_LATENCY` (10 s at 192 kHz), bounds the latency a node states (`add_node` refuses more with `EditError::NodeLatency`) and every arrival, the largest latency summed over the paths into a node or output (`connect` refuses a wire that would pass it with `EditError::PathLatency`). `Graph::arrivals` gives the arrival of every node and output in one pass. So no delay in a plan is longer than the budget, and a graph built by accepted edits always compiles to a plan `verify` accepts. The events a sum of event wires holds are the sum of its sources' `EventCapacity`, and never more than `EventCapacity::MAX`: `connect` refuses the wire that would pass it (`EditError::EventSumCapacity`) and `verify` refuses a plan whose sum does (`VerifyError::EventSumCapacity`). A `Graph` holds no gain, range, fade, mode, mix or smoothing.

## The program

A `Program` is what one block does, with no memory assigned. Its vertices are ops, in tasks: a `Process` calls one node, a `Sum` adds the audio values (or merges the event values) that wires bring into one input port, and a `Delay` shifts one value by a length. A value has one writer and any number of readers, so a value read k times is k edges. A port with no wire reads the silence buffer: its input is `None`. A delay line is its `Delay` op, named by its `DelaySite` (a wire, or the input port of an output, where the delay sits after the sum), and the line's contents carry to a later plan through that site. No two delay ops name one site.

## The plan

A `Draft` is what a compiler makes of a `Graph`: a `Program`, the `Buffers` (which buffer holds each value, and the size of each buffer), the width of the silence buffer that an input port with no wire reads, the `Stages` (where each stage of the tasks ends) and the output alignment. A `Draft` is unchecked; a `Plan` is a `Draft` that `Plan::verify` accepted, and `Plan::verify(&graph, draft)` is the only way to make one. It reads only the draft and the `Graph`, shares no code with the compiler, and makes four checks in order, the first failure being the error:

1. the draft is well formed: every id is in range, every value has one writer, the program has one `Process` for each node, and every port, value, buffer and delay agrees with the declarations and the graph;
2. every read follows its write, in an earlier stage or earlier in the same task;
3. values that share a buffer are never live in one stage;
4. every `Process::arrival`, every delay length and `Draft::alignment` equal the ones the verifier derives from the graph's wires and declarations by its own longest path, and every delay the timing needs is there.

Check 4 also requires a `Delay` op at every wire or output whose slack is positive and none where it is zero (`MissingDelay`, `UnneededDelay`). The checks do not prove that each port reads the value its wires name: the compiler's own tests show that. The audio side runs only a `Plan`.

```rust
use tutti_buffers::ChannelMap;
use tutti_graph_node::Declaration;
use tutti_graph_spec::{Graph, NodeKey, Port, Wire};
use tutti_units::Latency;

let mut graph = Graph::new();
let source = Declaration::new(Latency::ZERO).audio_output(ChannelMap::STEREO).build()?;
let [from] = source.audio_outputs().indices()?;
graph.add_node(NodeKey::new(1), source)?;
let to = graph.add_output(NodeKey::new(2), ChannelMap::STEREO)?;
graph.connect(Wire::Audio { from: Port::new(NodeKey::new(1), from), to })?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

The crate has no I/O, no thread and no `unsafe`.
