# 2.4 Values, operations and the program

<a id="s2-4"></a>

This chapter defines what one block computes, as a list of operations on values: call a node, sum wires, delay, copy.

The [diamond](diamond.md) lowers to seven operations: four node calls, two delays and one sum.

<a id="d9"></a>**D9 Value.** What one operation writes once per block: an audio value of a width, or an event value of a
slot count, which is its rate ([D72](delay-lines.md#d72)). `X = X_audio ⊔ X_event`; `size : X → buffer sizes`.

There is one value per output port of a `NodeCall`, one per `Sum` and one per `Delay`. A value has exactly one writer
and any number of readers; a value no operation reads (an unwired port, or a port that only feeds a line) is legal.

The writer is `wr : X → Op`; the readers are `rd(x)`. A delay reads a line, not a value, so a delay is no reader of the
value at its source.

<a id="d61"></a>**D61 Input binding.** What an input port reads: `Input = Value(x) | Silence(width)`. `Silence` reads silence of the
port's width (events: an empty block with no width). An unwired port is `Silence`; the verifier checks the width
against the declaration ([R112](../requirements/verifier.md#r112)).

<a id="d12"></a>**D12 Operation.** One step of a program: a call of a node (`NodeCall`, in `Operation::Call`), `Sum`, `Delay` or a copy (`ValueCopy`), the last three once per signal. A
copy reads one value and writes one of the same size; lowering inserts it before an in-place port whose input is still
read elsewhere ([D69](boundary-types.md#d69)).

| Operation | One per | Reads | Writes |
|---|---|---|---|
| `NodeCall(n)` | node of `V` (no outputs have one) | one binding `in(q)` per input port of `n` | one value `x_p` per output port `p`, of `|ω(p)|` or of the computed rate `κ(p)`; it feeds the line of `p` if there is one |
| `Sum(q)` (records its port `q`) | summed port, and the port of a delayed output | `ρ(e)` for each `e ∈ src(q)`, in order | one value `y_q` (audio: the common width; event: the sum of the input rates, with no ceiling); it feeds the line of `q` if there is one |
| `Delay(h, s)` (a delay) | `(h, s) ∈ Θ` | the line of `h`, `s` frames back | one value `y_(h,s)` of the line's size |

**What a port reads.** Let `ι(p, 0) = x_p` and `ι(h, s) = y_(h,s)` for `s > 0`. For a wire `e = (p, q)`,
`ρ(e) = ι(p, s(e))`: the source's own value if the slack is 0, else the delay's value. For an input port `q`:

```text
bind(q) = Silence(|ω(q)|)   if k(q) = 0            (events: Silence with no width)
bind(q) = Value(ρ(e_1))     if k(q) = 1
bind(q) = Value(y_q)        if k(q) ≥ 2, where y_q is the output of Sum(q), which reads (ρ(e_1), …, ρ(e_k))
```

An event port with draining wires ([D80](editing.md#d80)) reads, the same way, the sum of its connected values and the delays of those wires.

For an output `o` with port `q_o`: `val(o) = bind(q_o)` if `s(o) = 0` or `k(q_o) = 0`, else `Value(ι(h(o), s(o)))`, a
delay on the line `h(o) = Output(o)`. That line is fed by `Sum(q_o)`, which a delayed output has also when `k(q_o) = 1`;
it then reads `ρ(e_1)` alone.

<a id="d16"></a>**D16 Step model.** An operation reads all its inputs and then writes all its outputs. A sum is one operation with an
ordered read list; no operation accumulates into a value another writes. An operation writes over a value it reads
only through a tie ([D69](boundary-types.md#d69)), whose input it consumes.

<a id="d13"></a>**D13 Program.** `P = (size, val)`: the sizes of the values, in planes for audio and slots for events,
and what each output reads (`outputs`). The delay lines are not in it: `Plan::verify` derives them from the graph
([D74](plan.md#d74)). The operations are inside the tasks ([2.5](tasks.md#s2-5)).

The dataflow DAG has the operations as vertices, an edge `wr(x) → θ` for each `θ ∈ rd(x)`, and an edge from the feeder
of a line to each delay of that line; it is acyclic because `G` is.

A `NodeCall` names its node by `NodeKey` and holds value ids, never buffers. `Program` has no allocation and no table of
nodes.

Fields: `audio` and `events` (`ValueSizes<K>`) and `outputs: Box<[GraphOutput]>`.
