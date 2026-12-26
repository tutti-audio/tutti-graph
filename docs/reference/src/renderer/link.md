# 6.1 The link

<a id="s6-1"></a>

This page lists everything that passes between your thread and the audio thread. A new plan, for example, crosses as one
`Instance` through a slot that holds at most one.

The link is the set of primitive pairs below. Nothing else crosses: no value, param, published state, command, delay,
meter, inlet or wake request.

| Direction | What | Pair |
|---|---|---|
| control to audio | the next `Instance` | `tutti_rt_slot`: `SlotSender::send`, `SlotReceiver::receive` |
| control to audio | the frames to render | the argument of `Renderer::render`, any number ([R32](block.md#r32)) |
| audio to control | the replaced `Instance` | the same slot: `take_back` |
| audio to control | process time and the panicked flag of each node | `NodeMetrics::last_call_time`, `NodeMetrics::has_panicked` (gauges) |
| audio to control | idle reports found false (debug builds) | `NodeMetrics::idle_breaches` ([D70](../model/boundary-types.md#d70)) |
| audio to control | events refused past a rate | `NodeMetrics::refused_events` ([R139](../requirements/event-rates.md#r139)) |
| audio to control | log records | one bounded ring for each participant, read through the `LogDrain` ([R129](panics-logs.md#r129), [R130](panics-logs.md#r130)) |
| control to audio | the log level gate | one atomic word the renderer loads once per block ([R130](panics-logs.md#r130)) |
| audio to control | frames rendered | `Metrics::frames_rendered` |

<a id="r24"></a>**R24.** Every owning value the audio side keeps that must not be dropped there (an instance, a processor box, a reader)
shall carry a `tutti_rt_scope::ControlDrop`; a panic `Payload` of `tutti_rt_panic` already does. The audio side never
frees an instance.

*Test*
- (`render`): `rendering_allocates_and_frees_nothing` (adoption under the gate);
- `the_last_instance_goes_back_to_the_control_side_when_the_renderer_is_dropped`;
- (`tutti-graph`) `a_commit_frees_the_instances_the_renderer_gave_back_before_it_builds_the_next`;
- (`render`, `realtime.rs`) `an_instance_or_a_node_state_dropped_inside_a_block_panics_in_a_debug_build`.
