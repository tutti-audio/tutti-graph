# 2.6 Storage

<a id="s2-6"></a>

This chapter answers where each value lives in memory, and when two values may share it. They may when one is finished with
before the other is written.

The [diamond](diamond.md) has six audio values and needs room for three.

<a id="d53"></a>**D53 Lifetime.** A value is in use from its writer to its last reader. For values `x ≠ y`, `x ⊲ y`
(Definition 5 of 2.0) holds when `x` is not an output value, and `wr(x)` and every reader of `x` come before `wr(y)`
under `≺`.

An output value is in use after the last task, because the app reads it after the render. Delay lines are not values:
the instance owns them, keyed by line source.

<a id="d69-occupants"></a>**[D69](boundary-types.md#d69) recalled: occupants.** A tie of an `AudioInPlace` or
`EventInPlace` port ([D69](boundary-types.md#d69), [D71](boundary-types.md#d71)) joins its input value and its output
value into one **occupant**, with one offset. Every other value is an occupant on its own.

Lifetimes and `⊲` extend to occupants: an occupant is in use from the writer of its first value to the last reader of
its last.

<a id="d19"></a>**D19 Placement.** One arena per signal: an audio arena of samples of `F`, and an event arena of event
slots.

Each occupant has an offset in its signal's arena and a length: its channels, in planes, for audio (the renderer
multiplies offsets and lengths by `μ`, [R145](../requirements/compiler.md#r145)), its rate, in slots, for events. An
event value also has a count of stored events, which resets each block ([D71](boundary-types.md#d71)).

<a id="d20"></a>**D20 Safe placement.** Two occupants whose ranges overlap are ordered by `⊲`, one way or the other. No occupant lies
in the silence buffer, which is not part of an arena.

<a id="d54"></a>**D54 Best fit.** The dataflow strategy places occupants largest first, each at the lowest offset whose
gap fits it among the occupants it is not ordered with. Occupants that are ordered may share memory.

With equal sizes, the fewest places is the smallest chain cover of `⊲`, computable in polynomial time (T-c); best fit is
the heuristic, and the board reports its gap to the exact bound
([D65](../../../dev-guide/src/strategies/policy.md#d65)).

<a id="d63"></a>**D63 Storage.** `Storage { audio: ValueLayout<AudioSignal>, events: ValueLayout<EventSignal> }`. A
`ValueLayout<K>` has a length and an offset per value of its signal, in planes for audio and in slots for events; a
value's length is derived from its size, so the draft does not record it.

The silence buffer is audio of width `ω0`, derived by `Plan::verify` ([D74](plan.md#d74)) and not stored: the widest of
the audio input ports with no wire, the outputs and every audio value of the program, because a silent value is read
through it ([D70](boundary-types.md#d70)), as is an unwired port.

With none of these, `ω0 = 0`. For events it is empty. No value is in it and no operation writes it
([R119](../requirements/compiler.md#r119)).
