# 1.3 The minimality principle

<a id="s1-3"></a>

This page answers "should the graph do this, or should it be a node?". A volume fade, for example, shapes sound by choice,
so it is a gain node and an edit, and the graph has no fade of its own.

<a id="r72"></a>**R72.** Each stage shall do only what cannot be done outside it and shall hold no policy.

A stage keeps a behaviour only if:

- (a) it needs a view only that stage has (every path of the graph for latency alignment, every buffer lifetime for
  storage, the audio thread's own block and clock),
- (b) the audio thread cannot do without it (adopting an instance, the fuse, a delay line), or
- (c) it is the form of the model itself.

Anything that shapes sound by choice is a node, or a session built from ordinary nodes and edits; a stage takes what it
needs as data in its arguments and reads nothing else.

One fact has one reading: the Declaration for shape, the plan for structure, the frame number for position.

*Test:* none; a rule on the design, checked in review.

<a id="r1"></a>**R1.** The graph shall run a directed acyclic graph of processors, one block at a time, with no allocation, free, lock
or wait on the audio thread (the one exception is [R34](../requirements/audio-thread.md#r34): the panic runtime's own allocation).

*Test* (`tutti-graph`): `the_audio_thread_renders_the_figure_across_commits_the_control_thread_makes_at_the_same_time`.

<a id="r2"></a>**R2.** The graph shall accept structural change from a control thread while it runs and apply it at a block boundary:
no operation of a block sees a change that arrived after the block began.

*Test* (`tutti-graph`): `the_audio_thread_renders_the_figure_across_commits_the_control_thread_makes_at_the_same_time`.

<a id="r4"></a>**R4.** The graph shall not offer a fork. A running graph is never copied with its state; the session builds a new
graph from declarations.

*Test:* none; a negative rule on the API surface, and a new item shows in the diff.
