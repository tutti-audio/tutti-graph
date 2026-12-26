# `tutti-graph-spec`

<a id="s3-2"></a>

This crate is the description of a graph and of a compiled graph, as plain data, with the checks that a compiled one is
correct. Open this page to find the type that holds something.

A node is added to a `Topology` with `add_node`, and a compiled form of it is a `Plan`, which only `Plan::verify` makes.

`Topology` offers `nodes`, `outputs`, `declaration`, `is_output`, `wires`, `audio_sources`, `event_sources`, `node_keys`,
`contains_wire`, `topological_order`, `timing`, `event_rates` and the edits `add_node`, `add_output`, `remove`, `connect`, `disconnect` ([4.1](../../../reference/src/requirements/nodes-wires.md#s4-1)). `Timing`
offers `arrival`, `arrivals`, `alignment` and `slack(Site) -> Option<Samples>`, with `Site::Wire(Wire)` or
`Site::Output(NodeKey)`; `EventRates` offers `source`, `sink`, `sources` and `first_saturated`. The type hierarchy is a tree:

```text
Plan ─ wraps ─ Draft ┬─ Program ┬─ audio, events: ValueSizes<K>
                     │          └─ outputs: [GraphOutput { node, value: Input<AudioSignal> }]
                     ├─ tasks: TaskGraph ┬─ tasks: [Task { head, operations }] ─ Operation
                     │                   ├─ successors: offsets, targets (private)
                     │                   └─ in_degrees: [u32], priority: [Priority]
                     └─ storage: Storage { audio, events: ValueLayout<K> { len, offsets } }
     └─ keeps ─ derived (D74): arrivals, alignment, silence width,
                audio_lines, event_lines: DelayLines<K> ─ DelayLine { source, length, size }
```

`Operation` is `Call(NodeCall)`, `SumAudio`, `SumEvents`, `DelayAudio`, `DelayEvents`, `CopyAudio`, `CopyEvents`, with
the accessors `reads::<K>()`, `writes::<K>()`, `as_sum::<K>()`, `as_delay::<K>()` and `as_copy::<K>()`. `NodeCall {
node, audio, events }` holds a `PortValues<K> { inputs: Box<[Input<K>]>, outputs: Box<[ValueId<K>]>, in_place:
Box<[InPlace<K>]> }` per signal; an `InPlace<K>` names an in-place port's input and output values.

`Sum<K> { port, inputs, output }` and `Delay<K> { line, length, output }`; `ValueCopy<K> { input, output }` is the copy
of [D12](../../../reference/src/model/program.md#d12). `Input<K>` is `Value(ValueId<K>)` or `Silence(K::Silence)`.

A delay line is typed by signal: `K::LineSource` is `AudioLineSource` (`Source(Port<AudioSource>)` or `Output(NodeKey)`)
for audio and `Port<EventSource>` for events, so a `Delay` names no site. `OperationId { task: TaskId, index }`, with
`index` private.

`TaskGraph` is made by `TaskGraph::build` alone ([D24](../../../reference/src/model/tasks.md#d24)) and offers `task`,
`operation`, `tasks`, `operations`, `roots` and its three tables (`successors`, `in_degrees`, `priorities`); the
successor table is private, so no inconsistent table can be written.

A `DelayLine<K> { source, length, size }` is a row of the derived table
([D74](../../../reference/src/model/plan.md#d74)), read as `Plan::audio_lines` and `Plan::event_lines`.
