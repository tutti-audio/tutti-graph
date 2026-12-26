# A worked example: the diamond

<a id="s2-12"></a>

One graph, worked by hand through every definition of this chapter. The numbers are the ones the compiler and the verifier
compute; the tests `the_diamond_has_four_tasks_and_the_edges_between_its_layers`,
`the_diamond_needs_three_places_for_its_audio_values` and
`the_diamond_has_the_timing_lines_and_places_the_reference_works_out` pin the task graph, the placement, the timing and
the lines.

**The graph.** Keys 1 to 5, so key order is `S < A < B < M < Out`. All audio ports are stereo (width 2); the event output of
`S` has the absolute rate `κ = 16`. The largest block is `μ = 128` frames. The graph holds structure only.

| Node | Ports | λ |
|---|---|---|
| `S` source | audio out 0; event out 0 | 0 |
| `A` fast path | audio in 0; audio out 0 | 64 |
| `B` slow path | audio in 0; audio out 0 | 256 |
| `M` mixer | audio in 0; event in 0; audio out 0 | 0 |
| `Out` output | audio in 0 | 0 |

| Wire | From → to | Signal |
|---|---|---|
| `w1` | `S` audio out 0 → `A` audio in 0 | audio |
| `w2` | `S` audio out 0 → `B` audio in 0 | audio |
| `w3` | `A` audio out 0 → `M` audio in 0 | audio |
| `w4` | `B` audio out 0 → `M` audio in 0 | audio |
| `w5` | `S` event out 0 → `M` event in 0 | event |
| `w6` | `M` audio out 0 → `Out` audio in 0 | audio |

```text
          w1 ──▶ A (λ 64) ── w3 ──┐
S ──┬─ w2 ──▶ B (λ 256) ── w4 ──▶ M ── w6 ──▶ Out
    └────────── w5 (events) ────▶
```

**Timing, by hand.** The arrival of a node is the longest path over latencies into it.

| Node | Arrival `a` | Why |
|---|---|---|
| `S` | 0 | no in-wire |
| `A` | 0 | `a(S) + λ(S) = 0` |
| `B` | 0 | `a(S) + λ(S) = 0` |
| `M` | 256 | `max(a(A)+λ(A), a(B)+λ(B), a(S)+λ(S)) = max(64, 256, 0)` |
| `Out` | 256 | `a(M) + λ(M) = 256` |

The alignment is `A = a(Out) = 256`, and the slack of the output is `256 − 256 = 0`.

| Wire | Slack `s = a(to) − a(from) − λ(from)` | Needs |
|---|---|---|
| `w1` | 0 − 0 − 0 = 0 | nothing |
| `w2` | 0 − 0 − 0 = 0 | nothing |
| `w3` | 256 − 0 − 64 = **192** | a delay of 192 frames on the line of `A` audio out 0 |
| `w4` | 256 − 0 − 256 = 0 | nothing |
| `w5` | 256 − 0 − 0 = **256** | a delay of 256 frames on the line of `S` event out 0 |
| `w6` | 256 − 256 − 0 = 0 | nothing |

So `D = {w3, w5}`, the line sources are `Source(A.audio0)` and `S.event0`, the delays are `Θ = {(A.audio0, 192),
(S.event0, 256)}`, and each line has one delay, so `ℓ(A.audio0) = 192` and `ℓ(S.event0) = 256`.

Had `A`'s port also fed a node needing 100 frames, that line would stay one line of 192 frames with a second delay at 100.
The sum at `M` audio in 0 takes `w3` then `w4` (source order `A < B`).

**Lines.**

| Line | Feeder, derived from the source | Length `ℓ` | Storage |
|---|---|---|---|
| `A` audio out 0 | the call of `A` | 192 | a ring of `ℓ + μ = 192 + 128 = 320` frames of 2 channels: 640 samples |
| `S` event out 0 | the call of `S` | 256 | `κ · (⌈ℓ/μ⌉ + 1) = 16 · (2 + 1) = 48` event slots |

A ring of only 192 frames would be a block short ([D60](delay-lines.md#d60)).

**The lowered program.** Values are numbered as the compiler numbers them: audio values `a0` to `a5`, event values `e0` and `e1`.
Seven operations: four node calls, two delays and one sum.

| Operation | Reads | Writes |
|---|---|---|
| call `S` | | `a0` (2 channels), `e0` (16 slots); both feed lines or readers below |
| call `A` | `a0` | `a1` (2); it only feeds the line of `A` |
| call `B` | `a0` | `a2` (2) |
| delay `(A.audio0, 192)` | the line of `A` | `a3` (2) |
| sum into `M` audio in 0 | `a3`, then `a2` | `a4` (2) |
| delay `(S.event0, 256)` | the line of `S` | `e1` (16 slots, the rate of its source) |
| call `M` | `a4` (audio in), `e1` (event in) | `a5` (2) |

`w1`, `w2`, `w4` and `w6` need no operation: the source's value is the input. `Out` has no operation; it reads `a5` after the
render. `a1` and `e0` have no reader: their ports feed only a line, as an unwired port does.

**Tasks.** Chain contraction ([D51](tasks.md#d51)): `S` has three edges out (to `A`, to `B` and to the delay that
follows it), and `M` has three edges in, so only `M → Out` is one edge out of `M` and one in of `Out`.

The chains are `{S}`, `{A}`, `{B}` and `{M, Out}`, and the head of each task is the head of its chain. Both delays are
in the task of `M`, their only reader, after their feeders' tasks:

```text
Task S:  [ call S ]
Task A:  [ call A ]
Task B:  [ call B ]
Task M:  [ delay 192 on A's line, sum into M audio in 0, delay 256 on S's line, call M ]
```

The task graph is the transitive reduction of the edges between tasks: `S → A`, `S → B`, `A → M` and `B → M`. The edge
`S → M`, which the delay of `S`'s line asks for, is implied by the others.

The critical path is `S`, one of `A` and `B`, then `M`; the priorities are the b-levels under the weights, so `S` ranks
first, and `A` and `B` rank before `M`.

**Storage.** Two values may share memory when they are ordered by `⊲`. Among the audio values, `a0`, `a1` and `a2` are
pairwise unordered (`A` and `B` may run together, and both read `a0`), and so are `a2`, `a3` and `a4` (all three are
live at the sum).

No set of four is unordered, so the largest antichain is 3 and best fit meets that bound: an audio arena of 3 planes,
that is `3 · 128 = 384` samples per channel, 768 in all at `μ = 128`.

For events, `e0` is written by `S` before the delay writes `e1` and has no reader, so `e0 ⊲ e1`: one place of 16 slots
does for both. The silence width is `ω0 = 2`: every input port is wired, so only the output `Out` counts.

**The draft and its checks.**

`Plan::verify` finds, check by check:

- V1: each id in range and one writer per value, four node calls for the four nodes, one sum for the port that has two
  wires and an event delay of 16 slots;
- V2: every reader after its writer, and each delay after the feeder of its line, `a3` read by the sum in the same task;
- V3: every pair of values that share memory ordered by `⊲`;
- V4: the arrivals `0, 0, 0, 256, 256`, the alignment 256 and positive slack exactly at `w3` and `w5`, hence two delays,
  each present once;
- V5: that `M` audio in 0 reads `a4`, the output of the sum over `(a3, a2)` in the order of `w3`, `w4`, that the event
  input reads `e1`, and that `Out` reads `a5` since its slack is 0 (V5).
