# 6.3 One block

<a id="s6-3"></a>

This page follows one call of `render`. A call for 1000 frames with a largest block of 512, for example, runs two blocks,
of 512 and 488.

`Renderer::render(frames, outputs)` renders `frames` frames as a loop of blocks. Each block is one function with private
steps and no typestate:

1. `receive` the sent instance if any (`SlotReceiver::receive`, which makes it current and gives the old one back);
2. load the log gate once ([R130](panics-logs.md#r130));
3. execute the schedule on the pool (`for_each_with_thread`, each task walking its operation records in order with its
   participant's log value, [R144](../requirements/pool.md#r144));
4. advance the frame number by `ν` and publish it;
5. call `outputs` for each output of the instance that rendered the block.

The input of the step is the instance and the frames of the block; it reads no value, command or param.

<a id="r32"></a>**R32.** `render` shall take any number of frames (`Samples`) and render them in blocks of `min(remaining, μ)` frames, so a
block's length is made only by the renderer's own loop and no caller writes one; 0 frames is no work: no instance is
received and no frame is counted.

One call of `a + b` frames shall render bit for bit as a call of `a` then a call of `b`. There is no public block-length
type; `Io::new` refuses an empty block as `IoError::EmptyBlock`.

*Test* (`tutti-graph`): `a_call_of_any_length_renders_as_its_blocks_would`; `a_call_of_no_frames_renders_nothing`.

<a id="r77"></a>**R77.** The renderer shall publish the number of frames it has rendered, readable on the control side. It is 0 at
construction and rises by the block's frames after every task of the block is done; the count before a block is the
block's start frame `f`, from which `output_frame` is derived. The renderer keeps no block counter.

*Test* (`tutti-graph`): `a_chain_renders_the_analytic_figure`.

<a id="r87"></a>**R87.** `render` shall hand the values of every output to the app through its `outputs` closure, called after each block for
each output of the running instance in key order as `(offset, node, view)`: `offset` is the block's first frame within
the call and `view` a shared borrow of the output's buffer for that block, which cannot outlive the call.

The renderer never borrows a device buffer. All outputs have one latency ([R75](../requirements/timing-lines.md#r75)).

*Test* (`tutti-graph`): `a_chain_renders_the_analytic_figure`; `latency_is_compensated_across_a_diamond_with_unequal_paths`.

**Operations.** Each operation first reads the states of its inputs ([D70](../model/boundary-types.md#d70)).
- `Delay` (audio) writes frame `φ + i` as `x_h(φ + i − s)` from the line ([R107](delay-lines.md#r107)), or is silent when its window lies in
  the ring's silent stretch.
- `Delay` (events) emits the events of the line that fall due in this block, `s` frames after they were fed, in order. It emits only the events fed by the plans of its wire ([D80](../model/editing.md#d80)). Its value is as large as its line, so it drops none.
- `Sum` (audio) is silent when every input is silent. Otherwise it is the left fold of
  [R12](../requirements/nodes-wires.md#r12) over its inputs with sound, in `F`: the first is copied, then `+= x_i` for
  each later one, so NaN stays NaN and a sum of `-0.0` alone stays `-0.0`.

  When an input is silent, `+0.0` is added to the result, so a `-0.0` becomes `+0.0`.
- `Sum` (events) is a stable merge of the sources' events, the accumulator first on equal offsets.
- `Copy` copies its source and carries its state.
- `NodeCall` is skipped, its outputs silent or filled with its rest values
  ([R151](../requirements/node-contract.md#r151)), when the node reported idle, every audio input is silent, every event
  input is empty and `wakes`, asked then under the node's lock and fuse, answers `false`
  ([D70](../model/boundary-types.md#d70); a debug build may call it in place of the first skip, to check the report).

  Otherwise it locks the node's `ExclusiveCell` and claims its port ranges in the arenas, reading a silent value through
  the silence buffer.

  It fills the block's frames of each audio output, with silence or in a debug build NaN ([R116](nan-fill.md#r116)),
  sets each event output's count to 0, and fills a tied audio input with zeros if it is silent.

  It then builds `Io`, with the node's rate rings ([R139](../requirements/event-rates.md#r139)) and its participant's
  log slots ([R128](panics-logs.md#r128)), and calls `process` under the node's fuse between two reads of the clock.

  In the last block of a replaced plan, a node with a final call that the next plan does not call gets `end` in place of
  `process`, whether or not it reported idle ([R150](../graph/edits.md#r150)), and a node with a removed event wire gets
  `release` after `process` ([R152](../graph/edits.md#r152)).

  If the fuse is blown, the node's outputs are marked silent and the panic is logged ([R134](panics-logs.md#r134)).
  After the call the participant moves the node's log slots into its ring ([R129](panics-logs.md#r129)).

A feeder then writes the value it produced into the ring or event line it feeds, or advances the ring's silence stamp
when the value is silent.
