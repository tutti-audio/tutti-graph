# Types and symbols

<a id="s2-13"></a>

This page is an index: for each symbol of the model, the type or field that holds it in the code, and the other way round.
For example, the latency `λ` is what `Declaration::set_latency` sets.

Every symbol of the model has one type or field, and every field has one symbol, at the same level. "Role" is *choice* (the
compiler's), *forced* (determined by the graph and compared by a check) or *data* (a part of the graph).

**The graph, with the node's declaration (`tutti-graph-spec`, `tutti-graph-node`)**

| Type | Field or method | Symbol | Role |
|---|---|---|---|
| `Topology` | the nodes with their `Declaration`s | `V` | data |
| `Topology` | the outputs | `O` | data |
| `Topology` | the wires | `E` | data |
| `Topology` | `node_keys()` | `N` | forced |
| `Topology` | `audio_sources(port)`, `event_sources(port)` | `src(q)`; `k(q)` is its length | forced |
| `Topology` | `topological_order()` | the order of the nodes of [R65](../requirements/timing-lines.md#r65) | forced |
| `Topology` | `timing()`, `event_rates(&Lifetimes)` | the symbols of `Timing` and `EventRates` below | forced |
| `Declaration` | `latency` | `λ` | data |
| `Declaration` | `audio_inputs`, `audio_outputs` | `ω` of each audio port | data |
| `Declaration` | `event_outputs` (`OutputRate`: `FixedRate` or `RelativeRate`) | `κ` | data |
| `Port<P>` | node and port index | a port `(n, i)` of `In_σ` or `Out_σ` | data |
| `Wire` | `Audio { from, to }`, `Event { from, to }` | an element of `E_audio` or `E_event` | data |
| `NodeKey` | the key | the name of an element of `N` | data |
| `SignalKind` | `AudioSignal`, `EventSignal` and the associated types `Size`, `LineSource`, `Silence` | `σ`, the size of a value, `h ∈ H_σ`, the width of `Silence` | data |
| `AudioLineSource` | `Source(Port<AudioSource>)`, `Output(NodeKey)` | `Source(p)` and `Output(o)` of [D59](delay-lines.md#d59) | forced |
| `Timing` | `arrival`, `arrivals`, `alignment`, `slack(Site)` | `a`, `A`, `s` | forced |
| `Site` | `Wire(Wire)`, `Output(NodeKey)` | a delay site `z`, the argument of `s` | forced |
| `EventRates` | `source`, `sink`, `sources`, `first_saturated` | `κ` of every event port | forced |
| `Lifetimes`, `DrainingWire`, `GenerationRange` | the connected and draining event wires | `Rᵣ` and `σ` of [D59](delay-lines.md#d59) | data |

**The draft and the plan (`tutti-graph-spec`)**

| Type | Field or method | Symbol | Role |
|---|---|---|---|
| `Draft` | `program: Program` | `P` | forced |
| `Draft` | `tasks: TaskGraph` | the tasks, `≺` and the priorities | choice |
| `Draft` | `storage: Storage` | `β` | choice |
| `Program` | `audio`, `events` (`ValueSizes<K>`) | `size` on `X_audio`, `X_event` | forced |
| `Program` | `outputs: Box<[GraphOutput]>` | `val` | forced |
| `ValueId<K>` | the index | a value `x ∈ X_σ` | forced |
| `GraphOutput` | `node`, `value: Input<AudioSignal>` | `o ∈ O`, `val(o)` | forced |
| `Operation` | `Call`, `SumAudio`, `SumEvents`, `DelayAudio`, `DelayEvents`, `CopyAudio`, `CopyEvents` | `θ ∈ Θ`; accessors `reads`, `writes` | forced |
| `NodeCall` | `node`, `audio`, `events: PortValues<K>` | the call of `n` with its bindings and values | forced |
| `PortValues<K>` | `inputs`, `outputs`, `in_place` | `in(q)`, `x_p` and the ties | forced |
| `InPlace<K>` | `input`, `output` | the tie of [D69](boundary-types.md#d69) | forced |
| `Input<K>` | `Value(ValueId<K>)`, `Silence(K::Silence)` | a binding | forced |
| `Sum<K>` | `port`, `inputs`, `output` | `q`, `(ρ(e_1) … ρ(e_k))`, `y_q` | forced |
| `Delay<K>` | `line`, `length`, `output` | `h`, `s`, `y_(h,s)` | forced |
| `ValueCopy<K>` | `input`, `output` | the copy of [D12](program.md#d12) | forced |
| `TaskGraph` | `task_list()`, `successors(task)`, `in_degrees()`, `priorities()`; `TaskGraph::build` | tasks, edges, required counts, priorities | choice |
| `Task` | `head`, `operations` | `v_t`, the ordered list | choice |
| `TaskId`, `OperationId` | task index; task and position | the address of a task or an operation | forced by position |
| `Storage` | `audio`, `events: ValueLayout<K>` | `β` per signal | choice |
| `Plan` | `draft()`; `verify(&Topology, &Lifetimes, Draft)` | the draft once the five checks hold | forced |
| `Plan` | `arrival`, `alignment`, `audio_lines`, `event_lines`, `silence_width`, `event_rate`, `event_rates`, `final_call` | the values of [D74](plan.md#d74) | forced |
| `DelayLine<K>` | `source`, `length`, `size` | `h`, `ℓ(h)`, the size of the line | forced |

**Outside the draft**

| Type | Field or method | Symbol | Where |
|---|---|---|---|
| `Weights` | `get` | `wt` | compiler input |
| `compile`, `draft` | the compiler | `ι`, `Θ`, `H`, `ℓ`, the chains, `β` | `tutti-graph-plan` |
| `VerifyError` | one variant per refusal | the failed check | `tutti-graph-spec` |
| `Instance` | built by `Instance::new` from a plan and the handles | the renderer's state ([D23](../renderer/instance.md#d23)) | `tutti-graph-render` |
| `LineStorage`, `NodeHandle` | the handles that outlive an instance | [D73](delay-lines.md#d73) | `tutti-graph-render` |
| `Renderer` | `render(frames, outputs)` | the frame number `φ` advances by `ν` | `tutti-graph-render` |
| `Schedule`, `ThreadPool` | the pool's DAG and executor | the task graph at run time | `tutti-graph-pool` |
| `ExclusiveCell` | `lock` | the exclusion of a processor ([R115](../renderer/exclusion.md#r115)) | `tutti-graph-pool` |
| `Memory`, `SharedBuffer` | the one memory and its ranges | `B` and the arenas ([D77](../graph/memory-limit.md#d77)) | `tutti-graph-memory` |
| `Graph` | `add`, `connect`, `commit`, `reclaim` | the edits and the commit | `tutti-graph` |

**Symbol to type**

| Symbol | Type or field |
|---|---|
| `Σ`, σ | `SignalKind` with `AudioSignal`, `EventSignal` |
| `V`, `O`, `N` | the nodes and outputs of `Topology`; `Topology::node_keys()` |
| `λ`, `ω`, `κ` | the fields of `Declaration` |
| `a`, `A`, `s` | `Timing::arrival`, `Timing::alignment`, `Timing::slack` over `Site` |
| `D`, `h(z)`, `Θ` | not fields: derived by the compiler and again by `Plan::verify` |
| `h`, `H`, `ℓ` | `DelayLine::source`, `Plan::audio_lines`, `Plan::event_lines`, `DelayLine::length` |
| `f(h)` | derived from `h`; no field |
| `R(h)` | the capacity of a ring, derived by the renderer from `ℓ` and `μ`; no plan field |
| `μ`, `ν`, `φ` | `RenderConfig::max_block`; the frames of a block; `Metrics::frames_rendered` |
| `X_σ`, `x`, `size` | `ValueId<K>`, `ValueSizes<K>` |
| `bind(q)`, `ρ`, `ι` | derived (V5) and compared with `PortValues::inputs` |
| `wr`, `rd`, `≺`, `⊲` | not fields: recomputed by `Plan::verify` |
| `val` | `Program::outputs` |
| `β` | `Storage` |
| `ω0` | `Plan::silence_width` |
| `wt` | `Weights` |
| `switch`, old ring | the link a grown ring keeps to the ring it replaced ([R107](../renderer/delay-lines.md#r107)) |

**Symbols with no field, by design.** `D`, `h(z)`, `Θ`, `ℓ`, `f`, `R(h)`, `src(q)`, `k(q)`, `bind(q)`, `ρ`, `ι`, `wr`,
`rd`, `≺` and `⊲` are derived each time from the graph and the draft and stored by no type of the plan. **Fields with no
symbol, by design.**

The renderer's resolved records, `NodeState`, the panic payload and the metrics are mechanism with no symbol in the plan
model.
