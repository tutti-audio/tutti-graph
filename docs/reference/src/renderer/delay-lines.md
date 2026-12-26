# 6.4 Delay lines

<a id="s6-4"></a>

This page describes how delay lines are stored and how their contents survive an edit. A line that grows, for example, reads
the frames from before the edit out of its old ring until they have passed.

<a id="r106"></a>**R106.** An audio line shall be a ring of `ℓ + μ` frames of its source's width, frame `u` in slot `u
mod (ℓ + μ)`.

An event line shall hold `κ · (⌈ℓ/μ⌉ + 1)` slots, with `κ` the rate of its source and no other cap; it keeps the events
fed in its last `ℓ` frames and the block being fed.

The bound is tight: a bunched source fills it, and no block pattern passes it. A source within its rate never fills the
line.

A line is sized from the larger of its source's rate and its draining wires' rates ([D80](../model/editing.md#d80)), so
a lowered rate loses no event.

The bound is for one state of a node ([D72](../model/delay-lines.md#d72)). A node given a new state under the same key
starts a new window, so a line can then get more events than its slots. Such an event is lost and counted in
`lost_line_events`.

*Test* (`tutti-graph`): `a_lowered_rate_loses_no_event_on_a_line_across_the_swap`;
`a_draining_wire_ends_once_its_events_have_left_the_graph_and_the_next_commit_sizes_down`.

*Test*
- (`tutti-graph`): `an_edit_takes_only_what_the_old_instance_cannot_give`;
- `an_honest_source_loses_nothing_on_a_delayed_wire_at_any_block_size`;
- `a_bunched_source_at_every_phase_and_block_length_loses_nothing_on_a_delayed_wire`;
- (`render`): `an_event_line_has_rate_times_the_blocks_it_spans_plus_one_slots`;
- `an_event_line_of_a_rate_of_a_million_is_placed`;
- (`render`, `lines.rs`): `a_line_loses_and_counts_each_event_past_its_slots`;
- (`plan`): `the_event_arena_places_no_more_slots_than_the_values_hold_and_shares_them`.

<a id="r107"></a>**R107.** A delay line shall keep its contents across an edit with no copy. A line is found again in the new plan by its
source; let the old ring have capacity `c` (audio: `ℓ + μ`) and the new length be `ℓ'`.
- **It fits** (`ℓ' + μ ≤ c`, a shrink or a longer line within the capacity): the ring stays and only the delay offsets
  change.
- **It grows** (`ℓ' + μ > c`): the control side makes a ring of capacity `ℓ' + μ` that links to the old ring. The feeder
  records the first frame it writes into the new ring, `switch = φ_0`.

  A delay reads frame `u = φ + i − s` from the new ring if `u ≥ switch`, else from the old ring (silence if the old ring
  no longer has `u` or never had it).

  The old ring is read until the first block that starts at or after `switch + ℓ'`, where `ℓ'` is the new length of the
  line; at that block the link is dropped.

  A ring's first feed also links past every ring that was never fed, which holds nothing, so a chain holds only rings
  that were fed.

  The old ring is let go by the control side, never the audio side: the `Graph`'s `LineStorage` keeps a clone of every
  outgrown ring and frees it when `Arc::strong_count` is 1 (`LineStorage::reclaim`), so the audio side counts and frees
  nothing.
- **Result.** For every frame the old ring had, the delay of the new plan returns the stream `x_h` exactly, at any length.
  An edit that raises the alignment `A` lengthens every other line by the same amount and resets none of them.
- **Events.** An event line keeps the events fed in the last `horizon` frames, the longest length the line has had; it
  only grows.

  A line whose plan needs more slots than its list has gets a larger list, which takes the events and the horizon of the
  old one at its first feed, so the events in flight at the swap come out at the new length; a list that is large enough
  stays.

*Test*
- (`tutti-graph`, `rates.rs`): `an_edit_that_raises_the_alignment_gives_every_line_a_new_ring`;
- (`render`, `lines.rs`): `a_shorter_line_keeps_its_ring_and_reads_the_frames_before_the_swap`;
- `a_longer_line_reads_the_frames_before_the_swap_from_the_old_ring`;
- `a_longer_line_is_silent_only_for_the_frames_the_old_ring_no_longer_has`;
- `the_control_side_frees_the_old_ring_only_once_the_audio_side_has_let_it_go`;
- `a_swap_of_lines_allocates_and_frees_nothing_on_the_audio_thread`;
- `lines_render_the_same_bits_at_any_participant_count`;
- `the_events_in_flight_when_a_line_gets_a_larger_list_come_out_at_the_new_length`;
- `events_in_flight_survive_two_larger_lists_with_no_feed_between`;
- `frames_survive_two_larger_rings_with_no_feed_between`;
- `a_ring_never_fed_is_let_go_at_the_first_feed_of_the_ring_after_it`.

<a id="r108"></a>**R108. The two limits on "always keeps".** A new line starts silent (events: empty): its source had no
line before, since its wires waited nothing and no history was kept; a history for every port would cost a ring of `μ`
frames per port.

An audio line whose width changed starts silent too: a ring is shared only at an equal width. An event line has no such
limit: a larger list takes the events of the one before it ([R107](delay-lines.md#r107)).

*Test*
- (`tutti-graph`): `a_delay_line_of_a_new_length_keeps_every_frame_and_a_new_node_starts_new`;
- (`render`): `a_longer_line_reads_the_frames_before_the_swap_from_the_old_ring` (the new line);
- `an_audio_line_of_a_new_width_starts_silent`.
