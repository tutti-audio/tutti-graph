# 1.4 Vocabulary

<a id="s1-4"></a>

This page gives the one meaning of each word the book uses in a special sense. Come here when a term in a rule is not
clear.

One meaning per word. A word not in this table keeps its std meaning. "Run" is only a
verb.

| Word | Meaning |
|---|---|
| **signal** | what flows through a port: audio or events. Type level `SignalKind` with `AudioSignal` and `EventSignal`; dynamic name `Signal`. |
| **node** | a vertex of the `Topology`: a `Declaration` plus a `Node`/`Processor` pair, named by a `NodeKey`. A field or parameter that holds a `NodeKey` is called `node`. |
| **output** (alone) | a graph output: the boundary vertex with one audio input port and no other port. |
| **output port**, **input port** | a port of a node, always written with "port". |
| **port** | `Port<P>`: a node plus a port index `P`. |
| **wire** | an edge from an output port to an input port of one signal. It has no gain, delay or mode. |
| **source** | an output port that a wire brings into an input port. Never a value. |
| **value** | what one operation writes once per block and any number of operations read (`ValueId<K>`). |
| **buffer size** | the room a value or buffer needs: a channel count for audio (counted in planes by a plan), a slot count for events (`SignalKind::Size`). |
| **arena** | the storage of one signal's values: samples of `F` for audio, event slots for events (`Arena<K>`). A value has an offset in it. |
| **occupant** | a value, or the values an in-place port joins ([D69](../model/boundary-types.md#d69)), with one offset in an arena. |
| **silence buffer** | the buffer an unwired port or a silent value is read through: silence for audio, empty for events; outside the arenas. |
| **arrival**, **alignment** | `a(n)`: the frames a node's inputs lag the graph's inputs; `A`: the arrival every output is delayed to. |
| **slack** | the frames a wire or an output must wait so that every path into a node arrives together. |
| **delay site** | a wire or an output with positive slack. The `Site` type names one as the argument of `Timing::slack`. |
| **timing** | the arrivals, the alignment and the slacks together (`Timing`). |
| **delay line** | the ring of past frames of one source; **line source** names it; a **delay** reads it a stated length back; its **feeder** is the operation that writes the value at the line source. |
| **ring** | the storage of an audio delay line, kept in a handle. An event line keeps its events in an **event list**, also a handle. |
| **program** | the dataflow graph of one block. |
| **operation** | one vertex of the program: `NodeCall`, `Sum` or `Delay`. "Op" may be used in prose only. |
| **binding** | what an input port reads: `Input::Value` or `Input::Silence`. |
| **task** | a chain of operations one thread executes without a break; the unit the pool hands out. |
| **stage** | in the stage design only (the board's baseline, not compiled): a level of tasks, run in order with a barrier between levels. |
| **schedule** | the pool's executor input (`Schedule`), built by the renderer from a plan's task graph. |
| **draft**, **plan** | `Draft` is the compiler's unchecked output; `Plan` is a draft that `Plan::verify` accepted. |
| **storage** | the placement of values in the arenas: an offset per value (`Storage`). The silence width is derived, not stored ([D74](../model/plan.md#d74)). |
| **memory** | the one `Memory` the `Graph` owns: every value, delay ring and event list lives in it, under one optional limit in bytes ([D77](../graph/memory-limit.md#d77), [R102](../graph/memory-limit.md#r102)). |
| **task graph** | the tasks, their successors, required counts and priorities (`TaskGraph`), made only by `TaskGraph::build` ([D24](../model/tasks.md#d24)). |
| **block**, **frame**, **frame number** | the frames of one render call; one value per channel; the count of frames since the renderer's first, never reset by an edit. |
| **plane** | the samples of one channel for one block: `μ` samples. A plan counts audio in planes and the renderer multiplies by `μ` ([R145](../requirements/compiler.md#r145)). |
| **rate** | of an event output port: at most that many events in any `μ` frames ([D72](../model/delay-lines.md#d72)). The type is `Rate`, a count of events. |
| **handle** | a value the `Graph` owns that outlives an instance and that an instance holds: a node's state, a store, the silence buffer, an audio ring, an event list ([D73](../model/delay-lines.md#d73)). |
| **operation record** | one operation of a task as `Instance::new` resolved it (`ResolvedCall` for a node call): ranges and handles, checked once ([D23](../renderer/instance.md#d23)). |
| **log record** | one fixed-size line a node logs with `tutti-rt-log`'s macros (`tutti_rt_log::Record`, [R128](../renderer/panics-logs.md#r128)). |
| **worker**, **participant** | a pool thread; a worker or the caller. Each participant has one value of the pool's `PerThread`: its log slots and ring ([R128](../renderer/panics-logs.md#r128), [R129](../renderer/panics-logs.md#r129)). |
| **idle**, **spin** | the pool's wait state and its bounded busy-wait; a node is idle when it reports it with `Io::report_idle` ([D70](../model/boundary-types.md#d70)). "Idle" never names a buffer. |
| **session** | the layer of an application above the graph: it decides which nodes and wires exist. It is not part of this repository. |
| **instance** | a plan with the memory and state to run it, which the renderer plays ([D23](../renderer/instance.md#d23)). |
| **commit**, **adopt** | `commit` sends the edits as a new instance; the renderer *adopts* it at the start of a block. |
| **draining wire** | a disconnected or changed event wire that still has events on their way ([D80](../model/editing.md#d80)). |
| **final call**, **release** | the last calls a node gets when it, or a wire out of it, is removed, so it can end what it started ([R150](../graph/edits.md#r150), [R152](../graph/edits.md#r152)). |
| **dataflow strategy** | the compiler's one way of choosing tasks, order and memory ([D66](../../../dev-guide/src/strategies/policy.md#d66)). |
| **handover** | the interval in which a grown ring reads the older frames from the ring it replaced ([R107](../renderer/delay-lines.md#r107)). |
