# 6.6 Filled outputs, and nodes that write every frame

<a id="s6-6"></a>

This page is about what an audio output holds when a node is called. A node that leaves samples unwritten gives silence in a
release build and NaN (not a number) in a debug build, so the mistake is caught early and never plays what another node left
in the buffer.

<a id="r116"></a>**R116.** A node writes every frame of every output ([R79](../requirements/node-contract.md#r79)). The
buffers an instance takes from another hold the old plan's values, and a buffer is used again from value to value.

Before each call the renderer shall fill the block's frames of every audio output that is not in place: with `0.0` in a
release build, and with NaN in a debug build (`cfg!(debug_assertions)`), always, with no setter. An in-place port holds its
input. The test rig fills NaN in every build. A plugin adapter silences any channel its plugin leaves unwritten.

An output the node marked silent counts as written: a reader of it reads zeros, so the test rig zeroes it after the call
and the node need not write it.

The rig marks an audio input or an in-place port silent for the next run (zeroing its buffer), and with `honour_idle` on
it skips a call as the renderer does ([D70](../model/boundary-types.md#d70)).

*Test*
- (`tutti-graph`): `a_frame_a_node_skips_reads_as_nan_in_a_debug_build_and_as_silence_in_a_release_build` (CI runs the
  crate's tests in both);
- (`node`): `the_rig_marks_an_input_and_an_in_place_port_silent_for_one_run_and_zeroes_them`;
- `an_idle_node_with_every_input_marked_silent_is_skipped_only_when_the_rig_honours_idle`;
- `an_output_the_node_marked_silent_and_left_unwritten_reads_as_zeros_and_is_finite`.
