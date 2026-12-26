# 6.6 NaN fill, and nodes that write every frame

<a id="s6-6"></a>

This page is about finding a node that leaves samples unwritten. In a debug build, such a node's skipped samples read as NaN
(not a number), so the mistake is heard and caught early.

<a id="r116"></a>**R116.** A node writes every frame of every output ([R79](../requirements/node-contract.md#r79)),
because the buffers an instance takes from another hold the old plan's values.

The renderer shall show a node that skips frames: in a debug build (`cfg!(debug_assertions)`) it fills every audio
output with NaN before each call, always, with no setter; the test rig does the same. A plugin adapter silences any
channel its plugin leaves unwritten.

An output the node marked silent counts as written: a reader of it reads zeros, so the test rig zeroes it after the call
and the node need not write it.

The rig marks an audio input or an in-place port silent for the next run (zeroing its buffer), and with `honour_idle` on
it skips a call as the renderer does ([D70](../model/boundary-types.md#d70)).

*Test*
- (`tutti-graph`): `a_node_that_skips_frames_shows_the_nan_pattern_and_one_that_writes_them_all_does_not` (debug
  builds);
- (`node`): `the_rig_marks_an_input_and_an_in_place_port_silent_for_one_run_and_zeroes_them`;
- `an_idle_node_with_every_input_marked_silent_is_skipped_only_when_the_rig_honours_idle`;
- `an_output_the_node_marked_silent_and_left_unwritten_reads_as_zeros_and_is_finite`.
