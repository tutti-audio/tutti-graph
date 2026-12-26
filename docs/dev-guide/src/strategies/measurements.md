# 7.3 Measurements

<a id="s7-3"></a>

This page records figures that the design's choices rest on: how close each strategy comes to the bounds, and what compiling
and rendering cost. Open it before you trade one for the other.

They come from one machine. No test asserts them and no rule depends on them. To measure your own change, use the benches of
[How to test](../testing.md).

**The board's figures** (7 families, 105 instances from 10 to 1000 nodes; ratios, 1.000 is best). None is asserted in a
test and none is a requirement:

| strategy | `L / L_min` | arena / exact bound of its own order | arena / smallest arena | makespan gap, P = 2, 4, 8 |
|---|--:|--:|--:|---|
| baseline | 1.383 | 1.547 | 1.506 | 1.055, 1.034, 1.031 |
| dataflow | 1.000 | 1.009 | 1.462 | 1.033, 1.012, 1.015 |
| zero slack | 1.000 | 1.037 | 1.063 | 1.042, 1.025, 1.031 |

- Dataflow reaches the exact memory bound of its order on 70 of 105 (mean gap 0.9%, worst 10.0%); on the 75 equal-size
  instances it misses the T-c optimum on 26, a cost of best fit's greedy order.
- Zero slack (storage edges that never lengthen `L`) uses less arena than dataflow on 83 of 105, 43% in total, and
  pays at finite `P` (up to 16.5% makespan gap on `unbalanced/2/1000` at `P = 4`). Dataflow stays the default.
- The baseline's barriers lengthen `L` by 1.38 on geometric mean and up to 1.8; on chains it uses 8.9 times the arena.


**The dataflow strategy** (release build, 1000 nodes, 2248 operations, 972 tasks): compile 4.09 ms, verify
1.72 ms, instance 0.37 ms, one commit 6.19 ms. Placement takes about 1.7 ms of the compile; best fit scans the placed
ranges, and 83% of value pairs conflict on this graph, so O3 is not near-linear here. The silence payoff is in [D70](../../../reference/src/model/boundary-types.md#d70).

**The stage design**, the baseline strategy. *Figures* from one machine; none is asserted in a test and none is a
requirement. Release build: the median of 101 repetitions at 10 and 100 nodes, 15 at 1000.

Graphs: a fifth sources, the rest gains and latency nodes of 1 to 200 frames with up to 3 wires in, `1 + n/50` outputs
of up to 4 wires; blocks of up to 128 frames.

| nodes | operations | stages | lines | compile | verify | instance | one commit | instructions (compile / verify / instance) | allocations | bytes |
|---|---|---|---|---|---|---|---|---|---|---|
| 10 | 14 | 4 | 2 | 0.006 ms | 0.003 ms | 0.001 ms | 0.010 ms | 105 k / 58 k / 17 k | 345 | 49 887 |
| 100 | 239 | 11 | 47 | 0.144 ms | 0.118 ms | 0.025 ms | 0.29 ms | 1.70 M / 1.20 M / 0.24 M | 3 140 | 677 108 |
| 1000 | 2248 | 19 | 420 | 1.66 ms | 1.50 ms | 0.34 ms | 3.5 ms | 18.7 M / 14.0 M / 5.1 M | 27 075 | 6 621 825 |

- Compile and verify grow a little faster than linear. `verify` costs about as much as compile, the price of sharing no code
  with it.
- A full recompile per commit is cheap: one commit of a 1000-node graph is 3.5 ms of control thread, once per commit and
  only when the graph is edited (0.35% of a core at a 10 ms commit interval). 6.6 MB is allocated and
  freed per commit at 1000 nodes.

- Reuse (`an_edit_takes_only_what_the_old_instance_cannot_give`, 24 nodes): an edit that adds one chain allocates one new
  line, of its length and a block, and no arena or silence buffer the plan has not outgrown.
- Event sizes (random graphs): sizing by rate takes an event arena of 1 131 slots and 403 event-line slots, where one capacity for each block takes 17 959 and 18 560. Sizing by rate loses no event of an honest source at any block size (448 renders); a line sized for one block's capacity loses on 28.
- Memory for delay lines over 300 random graphs: 2951 lines holding 369 074 samples at length `ℓ`, against 3910 rings
  and 566 301 samples of one ring per wire (−35%); with the block of the ring (`ℓ + μ`, `μ = 128`) the lines hold 670
  386 samples (+18% over one ring of `ℓ` per wire).

  Worst case: 100 stereo sources and a node of latency 1 920 000 frames into two mixers: 100 lines of 1 920 000 frames ×
  2 channels = 3.07 GB in `f64`, several times a typical memory limit.
- Render stays allocation-free, including the block that adopts an instance and every block of a handover, and renders the
  analytic figure bit for bit at 0, 1, 3 and 7 workers on the diamond and on 120 random graphs.

**What [D70](../../../reference/src/model/boundary-types.md#d70) does not do.** These are listed as board challengers:
- **A skipped call still costs its task.** The task is still queued and counted. On a graph of trivial nodes with three
  workers, rendering with skipping measured 15% slower than without. Removing the task needs a conditional DAG.
- **One stamp per ring is conservative.** A delay whose window falls in an older silent gap reads in full while newer
  sound is in the ring. The bits are right, but that saving is lost. A short list of sound intervals per ring would
  recover it.
- **Silence propagates only through nodes that report rest or mark outputs.** A node that computes on zeros and never
  reports rest passes sound on.

**Measured** (64 synth → effect chains, 8 with notes, 64-frame blocks, release): the calls per block drop from 129 to
the predicted 17. For effects that compute on zeros, a block takes 7.6 to 8.0 times less time at 100 to 1,000
operations per sample. Effects that already return early on silent input gain 1.0 to 1.07 times.

**Evidence for [D80](../../../reference/src/model/editing.md#d80).**

A model (10 000 seeded runs of 20 000 frames, blocks of random length, random edits of wires, lengths, rates and nodes,
swaps at block starts, greedy sources and relative nodes) refused no honest push, lost no event on a line or in a delay,
and delivered every event once, at its time, to the wires that carried it when it was sent.

The alternative, a floor under each source's rate until `s + max(ℓ, μ)` with pushes checked against the unfloored rate,
refuses honest pushes of a relative node whose inputs fall and loses events in its delays; keeping the floors `D + μ`
longer still loses.

Ending a draining wire one frame before its end refuses a push; two frames before, a delay also skips an event.
