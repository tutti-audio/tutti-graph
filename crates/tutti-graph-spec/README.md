# tutti-graph-spec

The description of a tutti audio graph and its compiled plan, as plain data with a verifier.

The crate has three objects:

| Object | Is | Made by |
|---|---|---|
| `Topology` | the nodes, the outputs and the wires between their ports | the caller, through its edits |
| `Draft` | what one block does: a `Program` of values, a `TaskGraph` of operations and the `Storage` of the values | a compiler |
| `Plan` | a `Draft` the verifier accepted for one `Topology` | `Plan::verify` only |

## The graph

A `Topology` holds the nodes with the `Declaration` each one's `prepare` returned, the outputs with their channel maps, and the wires. A `Wire` runs from a *source* (an output port or an in-place port) to a *sink* (an input port or an in-place port) of one signal: `Wire::audio` and `Wire::event` take the port indices of the node crate, so an audio port cannot be wired to an event port and a wire cannot start at an input.

The fields are private and only the edits (`add_node`, `add_output`, `remove`, `connect`, `disconnect`) change a graph, so every `Topology` is valid: keys are unique, every wire joins two existing ports of equal channel maps, and the wires form no cycle. A refused edit changes nothing and names what it refused (`EditError`). The graph checks no limit: memory and the length of a delay are the editor's to bound.

What follows from the structure is derived, never stored beside it:

- `Topology::topological_order` is the one topological order: the smallest key first among the nodes whose wires in all come from earlier ones.
- `Topology::timing` gives the *arrival* of every node (the largest latency summed over the paths into it), the *alignment* of the outputs (their largest arrival) and the *slack* of each wire and output: the delay it needs so that every path lines up. A `Latency` is at most `2^32 − 1` frames and paths are summed in `u64`, so no sum overflows.
- `Topology::event_rates` gives the rate of every event port: the most events in any window of the largest block. A sink's rate is the sum of the rates wired into it; a source's is what its node states, fixed or relative to its sinks (`Declaration::event_rate`).

## The program

A `Program` is what one block does, with no memory assigned. A *value* is what one operation writes: audio of some channels, or a list of events of some rate. It has one writer and any number of readers. The operations are:

- `NodeCall`: a call of one node over the values of its ports. An in-place port names two values, the one it holds on entry and the one after, which share one buffer (`InPlace`).
- `Sum`: the audio values added (or the events merged) that the wires bring into one sink, in source order.
- `Delay`: a read of a delay line some frames back. A line is fed by a source, or by the sum into an output with several wires; `Plan` derives the lines from the graph.
- `ValueCopy`: a copy of a value or of silence, for an in-place port whose input is still read elsewhere or has no wire.

A port with no wire reads silence. The operations sit in the tasks of a `TaskGraph`: a task is a chain one thread runs without a break, and an edge says a task waits for another. `TaskGraph::build` takes the tasks in an order in which each follows those it waits for, so a task graph has no cycle and its tables agree with its edges by construction.

## The plan

`Plan::verify(&graph, &lifetimes, draft)` is the only way to make a `Plan`. It derives the timing, the rates and the lines from the graph by its own walk, with the wires `lifetimes` (`Lifetimes`) states: the plan each event wire entered at, and the draining wires that still deliver what was sent over them. It shares no code with a compiler, and makes five checks in order; the first that fails is the error (`VerifyError`):

1. the draft is well formed: every id is in range, every value has one writer and lies inside its arena, every node has one `NodeCall`, and every port, value and delay agrees with the declarations and the rates;
2. every read follows its write on any number of threads, every delay follows what feeds its line, and the input of an in-place port is read by nothing after the call;
3. values that share units of an arena are never live at once;
4. a delay is at every wire and output whose slack is positive and every draining wire with a length, of that length and for that wire's plans, and nowhere else;
5. every port and output reads what its wires give: silence, the source's value, its delay, or the sum of them in source order, then the delays of its draining wires; every sum and copy is one some port reads.

So a renderer that runs only a `Plan` computes what the graph's wires say, and the same at any number of threads.

```rust
use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_graph_node::Declaration;
use tutti_graph_spec::{
    ValueLayout, Draft, GraphOutput, Input, NodeKey, Operation, Plan, Port, PortValues, Priority, NodeCall,
    Program, Lifetimes, Storage, Task, TaskGraph, Topology, ValueId, ValueSizes, Wire,
};

// A stereo source wired to an output.
let mut graph = Topology::new();
let mut declaration = Declaration::new();
let from = declaration.audio_output(ChannelMap::STEREO);
graph.add_node(NodeKey::new(1), declaration)?;
let to = graph.add_output(NodeKey::new(2), ChannelMap::STEREO)?;
graph.connect(Wire::audio(Port::new(NodeKey::new(1), from), to))?;

// One task calls the source, which writes value 0; the output reads it.
let call = NodeCall::new(
    NodeKey::new(1),
    PortValues::new([], [ValueId::new(0)], []),
    PortValues::new([], [], []),
);
let tasks = TaskGraph::build(|tasks| {
    tasks.push(Task::new(NodeKey::new(1), [Operation::Call(call)]), Priority::new(0), []);
});
let program = Program::new(
    ValueSizes::new([ChannelCount::STEREO]),
    ValueSizes::new([]),
    [GraphOutput { node: NodeKey::new(2), value: Input::Value(ValueId::new(0)) }],
);
let storage = Storage::new(ValueLayout::new(2, [0]), ValueLayout::new(0, []));
let plan = Plan::verify(&graph, &Lifetimes::new(), Draft::new(program, tasks, storage))?;
assert_eq!(plan.silence_width(), ChannelCount::STEREO);
# Ok::<(), Box<dyn std::error::Error>>(())
```

The crate has no I/O, no thread and no `unsafe`.

## Specification and guide

The rules this crate follows are in [The tutti-graph Reference](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/README.md): [2.1 The graph](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/model/graph.md), [2.7 Draft and plan](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/model/plan.md), [2.8 The five checks](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/model/checks.md), [4.4 The verifier](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/requirements/verifier.md). How it is built and tested is in [The Contributor Guide](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/README.md): [`tutti-graph-spec`](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/crates/spec.md), [Errors](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/crates/errors.md).

## Licence

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT licence](LICENSE-MIT) at your option.
