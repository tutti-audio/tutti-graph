# 2.9 The limits

<a id="s2-9"></a>

This chapter answers what bounds the size of a graph: the memory, under one optional limit that is checked at `commit`.

For example, 100 stereo sources that each wait 10 s at 192 kHz need 100 delay lines of that length.

<a id="d62"></a>**D62 Limits.** No plan holds a limit. The largest block is the `max_block` of the one `RenderConfig`;
the compiler and `Plan::verify` take none. The graph has one memory ([D77](../graph/memory-limit.md#d77)), with an
optional limit set on the builder and no default.

What a graph takes follows from the timing and the rates alone (the audio lines take `Σ_{h ∈ H_audio} (ℓ(h) + μ) · |ω(h)|`
samples and the event lines `Σ_{h ∈ H_event} κ(h) · (⌈ℓ(h)/μ⌉ + 1)` slots; sharing a line between wires divides it by
the fan-out, it does not bound it: 100 stereo sources into two mixers, each waiting 1 920 000 frames, 10 s at 192 kHz,
need 100 lines of that length), but the bytes are known exactly only once an instance is placed, so the limit is checked
there, at commit, and nowhere else ([R102](../graph/memory-limit.md#r102)).

A saturated rate is refused at compile ([R140](../requirements/event-rates.md#r140)).
