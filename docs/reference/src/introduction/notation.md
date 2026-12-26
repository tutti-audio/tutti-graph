# 1.5 Notation

<a id="s1-5"></a>

This page lists the symbols of the definitions. In the [diamond](../model/diamond.md), for example, `μ = 128` is the
largest block and `κ = 16` the rate of the source's event output.

| Symbol | Meaning |
|---|---|
| `ℕ` | the non-negative integers |
| `[a, b]` | the integers from `a` to `b` |
| `F` | the graph's sample type (`f32` or `f64`; the two never mix) |
| `μ` | the largest block |
| `ν` | the frames of one block |
| `φ` | the frame number at which a block starts |
| `K` | the node keys, ordered as the numbers inside them |
| `P` | the participants working on a block (unknown in advance, because workers may arrive late or not at all) |
| `m` | the number of stages |
| `κ(p)` | the rate of event output port `p` ([D72](../model/delay-lines.md#d72)) |
| `ℓ(h)` | the length of delay line `h` ([D59](../model/delay-lines.md#d59)) |

A step is `In → Result<Out, Err>`; an error names its cause.
