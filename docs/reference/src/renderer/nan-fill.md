# 6.6 NaN fill, and nodes that write every frame

<a id="s6-6"></a>

<a id="r116"></a>**R116.** A node writes every frame of every output ([R79](../requirements/node-contract.md#r79)), because the buffers an instance takes from another hold the old
plan's values. The renderer shall show a node that skips frames: in a debug build (`cfg!(debug_assertions)`) it fills every
audio output with NaN before each call, always, with no setter; the test rig does the same. A plugin adapter silences any
channel its plugin leaves unwritten.

*Test* (`tutti-graph`): `a_node_that_skips_frames_shows_the_nan_pattern_and_one_that_writes_them_all_does_not` (debug builds).
