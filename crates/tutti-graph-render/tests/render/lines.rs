//! Delay lines (D59, D60, R106 to R108): a delay reads its source a length back, a line that fits keeps
//! its ring across a swap, a longer line reads the frames before the swap from the old ring, the
//! control side frees an old ring once the audio side lets it go, and the events of a line come out
//! a length later, across a swap too.

use crate::rig::{BLOCK, FnProcessor, Rig, declare};
use tutti_buffers::ChannelMap;
use tutti_events::Timed;
use tutti_graph_node::{AudioInput, AudioOutput, Declaration, FixedRate, Io};
use tutti_graph_spec::{NodeKey, Port};
use tutti_ump::Ump;
use tutti_units::{Latency, Samples};

/// A graph whose output is its source delayed: S writes `u + 1` at frame `u` in each block whose
/// start `sounds`, and marks the others silent; M reads S directly and a node of latency `length`, so the
/// direct wire waits `length` frames on a line of S. M writes what it reads from S, or 1 for a block
/// in which that input is silent when `flag_silence`.
struct Delayed {
    source: Port<AudioOutput>,
    late_input: Port<AudioInput>,
    late_key: u64,
}

fn delayed(rig: &mut Rig, length: usize, sounds: fn(u64) -> bool, flag_silence: bool) -> Delayed {
    let declaration = declare().audio_output(ChannelMap::MONO).build().unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    let mut next = 0u64;
    let source = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let silent = !sounds(next);
            let (_, mut outputs) = io.audio();
            let mut planes = outputs.get_mut(out);
            let plane = planes.plane_mut(0);
            for (i, sample) in plane.iter_mut().enumerate() {
                *sample = if silent {
                    0.0
                } else {
                    (next + i as u64 + 1) as f32
                };
            }
            next += plane.len() as u64;
            if silent {
                io.silence_audio_output(out);
            }
        }),
    );
    let declaration = declare()
        .audio_input(ChannelMap::MONO)
        .audio_input(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [direct, late] = declaration.audio_inputs().indices().unwrap();
    let [mixed] = declaration.audio_outputs().indices().unwrap();
    let mix = rig.add(
        3,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let silent = io.audio_input_is_silent(direct);
            let (inputs, mut outputs) = io.audio();
            let mut planes = outputs.get_mut(mixed);
            let target = planes.plane_mut(0);
            if flag_silence {
                target.fill(if silent { 1.0 } else { 0.0 });
            } else {
                target.copy_from_slice(inputs.get(direct).plane(0));
            }
        }),
    );
    let source = Port::new(source, out);
    rig.audio(source, Port::new(mix, direct));
    let output = rig.output(9, ChannelMap::MONO);
    rig.audio(Port::new(mix, mixed), output);
    let mut graph = Delayed {
        source,
        late_input: Port::new(mix, late),
        late_key: 0,
    };
    relengthen(rig, &mut graph, length);
    graph
}

/// Replaces the late node with one of latency `length`, under a new key.
fn relengthen(rig: &mut Rig, graph: &mut Delayed, length: usize) {
    if graph.late_key != 0 {
        rig.remove(NodeKey::new(graph.late_key));
    }
    graph.late_key = if graph.late_key == 0 {
        10
    } else {
        graph.late_key + 1
    };
    let declaration = Declaration::builder()
        .latency(Latency::new(Samples::new(length)).unwrap())
        .audio_input(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [input] = declaration.audio_inputs().indices().unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    let late = rig.add(
        graph.late_key,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let (_, mut outputs) = io.audio();
            outputs.get_mut(out).plane_mut(0).fill(0.0);
        }),
    );
    rig.audio(graph.source, Port::new(late, input));
    rig.audio(Port::new(late, out), graph.late_input);
}

fn always(_: u64) -> bool {
    true
}

/// The output's frames, mono.
fn output(rig: &mut Rig, frames: usize) -> Vec<f32> {
    rig.render(frames)
        .remove(&NodeKey::new(9))
        .unwrap()
        .remove(0)
}

/// The source delayed by `length` at frames `from..to`: `u - length + 1`, or 0 where `u - length`
/// is not a frame of `kept`.
fn expected(from: u64, to: u64, length: u64, kept: core::ops::Range<u64>) -> Vec<f32> {
    (from..to)
        .map(|u| match u.checked_sub(length) {
            Some(frame) if kept.contains(&frame) => (frame + 1) as f32,
            _ => 0.0,
        })
        .collect()
}

#[test]
fn a_delay_reads_its_source_its_length_back_and_silence_before_frame_0() {
    let mut rig = Rig::new(0);
    delayed(&mut rig, 24, always, false);
    rig.commit();
    assert_eq!(output(&mut rig, 96), expected(0, 96, 24, 0..u64::MAX));
    assert_eq!(rig.lines().len(), 1);
}

#[test]
fn a_shorter_line_keeps_its_ring_and_reads_the_frames_before_the_swap() {
    let mut rig = Rig::new(0);
    let mut graph = delayed(&mut rig, 24, always, false);
    rig.commit();
    output(&mut rig, 48);
    relengthen(&mut rig, &mut graph, 10);
    rig.commit();
    assert_eq!(rig.lines().unused_len(), 0, "the ring fits and is kept");
    assert_eq!(output(&mut rig, 48), expected(48, 96, 10, 0..u64::MAX));
}

#[test]
fn a_longer_line_reads_the_frames_before_the_swap_from_the_old_ring() {
    let mut rig = Rig::new(0);
    let mut graph = delayed(&mut rig, 24, always, false);
    rig.commit();
    output(&mut rig, 48);
    // The old ring holds 24 + 16 frames, 8..48; a line of 30 needs 46.
    relengthen(&mut rig, &mut graph, 30);
    rig.commit();
    assert_eq!(rig.lines().unused_len(), 1, "the line has a new ring");
    assert_eq!(output(&mut rig, 64), expected(48, 112, 30, 0..u64::MAX));
}

#[test]
fn a_ring_kept_by_a_shorter_line_still_reads_the_old_ring_when_the_line_grows_back() {
    let mut rig = Rig::new(0);
    let mut graph = delayed(&mut rig, 24, always, false);
    rig.commit();
    // The first ring holds 24 + 16 frames: 8..48 by the swap.
    output(&mut rig, 48);
    // A line of 40 needs a ring of 56, which reads the frames before 48 from the first.
    relengthen(&mut rig, &mut graph, 40);
    rig.commit();
    output(&mut rig, 16);
    // A line of 10 keeps the ring of 56; the block at 64 is past 48 + 10.
    relengthen(&mut rig, &mut graph, 10);
    rig.commit();
    output(&mut rig, 16);
    // A line of 40 again keeps it too, and its delay at 80 reads 40..56: 40..48 are the first ring's.
    relengthen(&mut rig, &mut graph, 40);
    rig.commit();
    assert_eq!(output(&mut rig, 16), expected(80, 96, 40, 0..u64::MAX));
}

#[test]
fn a_longer_line_is_silent_only_for_the_frames_the_old_ring_no_longer_has() {
    let mut rig = Rig::new(0);
    let mut graph = delayed(&mut rig, 24, always, false);
    rig.commit();
    output(&mut rig, 48);
    // At the swap the old ring holds frames 8..48: a delay of 50 finds 8 on, and silence before.
    relengthen(&mut rig, &mut graph, 50);
    rig.commit();
    assert_eq!(output(&mut rig, 64), expected(48, 112, 50, 8..u64::MAX));
}

#[test]
fn the_control_side_frees_the_old_ring_only_once_the_audio_side_has_let_it_go() {
    let mut rig = Rig::new(0);
    let mut graph = delayed(&mut rig, 24, always, false);
    rig.commit();
    output(&mut rig, 48);
    relengthen(&mut rig, &mut graph, 30);
    rig.commit();
    let before = rig.memory().allocated();
    // The new ring holds 30 + 16 frames, so a delay of it can reach back to the swap at 48 until the
    // block that starts at 48 + 46: it keeps the old ring through the block at 80.
    output(&mut rig, 48);
    rig.free_returned();
    assert_eq!(
        rig.lines().unused_len(),
        1,
        "a delay can still reach the old ring"
    );
    output(&mut rig, 16);
    rig.free_returned();
    assert_eq!(rig.lines().unused_len(), 0);
    assert!(
        rig.memory().allocated() < before,
        "the old ring's range is free"
    );
}

#[test]
fn a_swap_of_lines_allocates_and_frees_nothing_on_the_audio_thread() {
    let mut rig = Rig::new(2);
    let mut graph = delayed(&mut rig, 24, always, false);
    rig.commit();
    rig.render_without_allocating(48);
    relengthen(&mut rig, &mut graph, 30);
    rig.commit();
    // Through the first feed of the new ring and the block that lets the old one go.
    rig.render_without_allocating(64);
}

#[test]
fn lines_render_the_same_bits_at_any_participant_count() {
    let run = |workers| {
        let mut rig = Rig::new(workers);
        let mut graph = delayed(&mut rig, 24, always, false);
        rig.commit();
        let mut frames = output(&mut rig, 48);
        relengthen(&mut rig, &mut graph, 50);
        rig.commit();
        frames.extend(output(&mut rig, 64));
        frames.into_iter().map(f32::to_bits).collect::<Vec<_>>()
    };
    assert_eq!(run(0), run(3));
}

#[test]
fn a_delay_is_silent_exactly_when_every_frame_it_reads_was_fed_as_silence() {
    let mut rig = Rig::new(0);
    // The source sounds in frames 0..16 only; the delay of 24 reads them in the blocks at 16 and 32.
    delayed(&mut rig, 24, |start| start == 0, true);
    rig.commit();
    let flags: Vec<f32> = output(&mut rig, 5 * BLOCK)
        .chunks(BLOCK)
        .map(|block| block[0])
        .collect();
    assert_eq!(flags, [1.0, 0.0, 0.0, 1.0, 1.0]);
}

/// An event graph: S pushes an event tagged `f` at each frame `f` of `frames`, and a node of
/// latency `length` makes the wire from S to the sink wait on a line. The sink writes each event's
/// tag at the frame it arrives at.
struct EventDelayed {
    audio: Delayed,
}

fn event_delayed(rig: &mut Rig, length: usize, frames: Vec<u64>) -> EventDelayed {
    let declaration = declare()
        .audio_output(ChannelMap::MONO)
        .event_output(FixedRate::new(2).unwrap())
        .build()
        .unwrap();
    let [audio] = declaration.audio_outputs().indices().unwrap();
    let [events] = declaration.event_outputs().indices().unwrap();
    let mut next = 0u64;
    let source = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let block = io.block_frames().get() as u64;
            {
                let (_, mut outputs) = io.audio();
                outputs.get_mut(audio).plane_mut(0).fill(0.0);
            }
            let mut writer = io.event_output(events);
            for &frame in frames
                .iter()
                .filter(|&&f| (next..next + block).contains(&f))
            {
                let _ = writer.push(Timed {
                    offset: Samples::new((frame - next) as usize),
                    value: Ump::masked([frame as u32, 0, 0, 0]),
                });
            }
            next += block;
        }),
    );
    let declaration = declare()
        .audio_input(ChannelMap::MONO)
        .event_input()
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [late] = declaration.audio_inputs().indices().unwrap();
    let [input] = declaration.event_inputs().indices().unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    let sink = rig.add(
        3,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let mut seen = [0.0f32; BLOCK];
            for event in io.event_input(input).iter() {
                if let Some(slot) = seen.get_mut(event.offset.get()) {
                    *slot = event.value.words()[0] as f32;
                }
            }
            let (_, mut outputs) = io.audio();
            let mut planes = outputs.get_mut(out);
            let target = planes.plane_mut(0);
            target.copy_from_slice(&seen[..target.len()]);
        }),
    );
    rig.event(Port::new(source, events), Port::new(sink, input));
    let output = rig.output(9, ChannelMap::MONO);
    rig.audio(Port::new(sink, out), output);
    let mut graph = EventDelayed {
        audio: Delayed {
            source: Port::new(source, audio),
            late_input: Port::new(sink, late),
            late_key: 0,
        },
    };
    relengthen(rig, &mut graph.audio, length);
    graph
}

/// The frames of `output`, counted from `from`, that hold an event, with the event's tag.
fn arrivals(output: &[f32], from: u64) -> Vec<(u64, u32)> {
    output
        .iter()
        .enumerate()
        .filter(|(_, tag)| **tag != 0.0)
        .map(|(i, tag)| (from + i as u64, *tag as u32))
        .collect()
}

#[test]
fn an_event_line_delivers_each_event_its_length_later() {
    let mut rig = Rig::new(0);
    event_delayed(&mut rig, 24, vec![5, 20, 37]);
    rig.commit();
    let frames = output(&mut rig, 96);
    assert_eq!(arrivals(&frames, 0), [(29, 5), (44, 20), (61, 37)]);
}

#[test]
fn the_events_in_flight_when_a_line_gets_a_larger_list_come_out_at_the_new_length() {
    let mut rig = Rig::new(0);
    let mut graph = event_delayed(&mut rig, 24, vec![20, 30]);
    rig.commit();
    // Both events are fed before the swap at 32 and are due after it.
    assert!(arrivals(&output(&mut rig, 32), 0).is_empty());
    // A list of rate 2 for 24 frames holds 2 · 3 events; for 60 frames it needs 2 · 5.
    relengthen(&mut rig, &mut graph.audio, 60);
    rig.commit();
    assert_eq!(rig.lines().unused_len(), 1, "the line has a new list");
    let frames = output(&mut rig, 96);
    assert_eq!(arrivals(&frames, 32), [(80, 20), (90, 30)]);
    assert_eq!(rig.control_metrics().lost_line_events(), 0);
}

#[test]
fn a_frame_fed_as_silence_reads_as_zero_after_the_ring_comes_round() {
    let mut rig = Rig::new(0);
    // Sound in the blocks at 0 and 48 only. The ring of 24 + 16 frames puts frames 40..48 in the
    // slots of frames 0..8, so the block at 64 reads silence fed over the sound of a lap before.
    delayed(&mut rig, 24, |start| start == 0 || start == 48, false);
    rig.commit();
    let frames = output(&mut rig, 80);
    let sound = |frame: u64| [0..16, 48..64].iter().any(|range| range.contains(&frame));
    let expected: Vec<f32> = (0..80u64)
        .map(|u| match u.checked_sub(24) {
            Some(frame) if sound(frame) => (frame + 1) as f32,
            _ => 0.0,
        })
        .collect();
    assert_eq!(frames, expected);
}

#[test]
fn events_in_flight_survive_two_larger_lists_with_no_feed_between() {
    let mut rig = Rig::new(0);
    let mut graph = event_delayed(&mut rig, 24, vec![20, 30]);
    rig.commit();
    assert!(arrivals(&output(&mut rig, 32), 0).is_empty());
    // A larger list is built and never sent, so never fed; a still larger one follows it.
    relengthen(&mut rig, &mut graph.audio, 60);
    rig.build().unwrap().free(rig.memory()).unwrap();
    relengthen(&mut rig, &mut graph.audio, 120);
    rig.commit();
    let frames = output(&mut rig, 192);
    assert_eq!(arrivals(&frames, 32), [(140, 20), (150, 30)]);
}

#[test]
fn frames_survive_two_larger_rings_with_no_feed_between() {
    let mut rig = Rig::new(0);
    let mut graph = delayed(&mut rig, 24, always, false);
    rig.commit();
    output(&mut rig, 48);
    relengthen(&mut rig, &mut graph, 30);
    rig.build().unwrap().free(rig.memory()).unwrap();
    relengthen(&mut rig, &mut graph, 50);
    rig.commit();
    assert_eq!(output(&mut rig, 64), expected(48, 112, 50, 8..u64::MAX));
}

#[test]
fn a_ring_never_fed_is_let_go_at_the_first_feed_of_the_ring_after_it() {
    let mut rig = Rig::new(0);
    let mut graph = delayed(&mut rig, 24, always, false);
    rig.commit();
    output(&mut rig, 48);
    relengthen(&mut rig, &mut graph, 30);
    rig.build().unwrap().free(rig.memory()).unwrap();
    relengthen(&mut rig, &mut graph, 50);
    rig.commit();
    output(&mut rig, 16);
    rig.free_returned();
    // The first ring is still read; the one never fed is linked by nothing and freed.
    assert_eq!(rig.lines().unused_len(), 1);
}

/// A graph whose output, of `map`, is its source delayed 24 frames: the source, key 1, writes
/// `u + 1` at each of its frames `u` counted from its first call, on every channel.
fn delayed_of(rig: &mut Rig, map: ChannelMap) {
    let declaration = declare().audio_output(map).build().unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    let mut next = 0u64;
    let source = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let (_, mut outputs) = io.audio();
            let mut planes = outputs.get_mut(out);
            let mut frames = 0;
            for plane in planes.iter_mut() {
                for (i, sample) in plane.iter_mut().enumerate() {
                    *sample = (next + i as u64 + 1) as f32;
                }
                frames = plane.len();
            }
            next += frames as u64;
        }),
    );
    let late = Declaration::builder()
        .latency(Latency::new(Samples::new(24)).unwrap())
        .audio_input(map)
        .audio_output(map)
        .build()
        .unwrap();
    let [late_in] = late.audio_inputs().indices().unwrap();
    let [late_out] = late.audio_outputs().indices().unwrap();
    let late = rig.add(
        2,
        late,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let (_, mut outputs) = io.audio();
            outputs
                .get_mut(late_out)
                .iter_mut()
                .for_each(|plane| plane.fill(0.0));
        }),
    );
    let mix = declare()
        .audio_input(map)
        .audio_input(map)
        .audio_output(map)
        .build()
        .unwrap();
    let [direct, delayed] = mix.audio_inputs().indices().unwrap();
    let [mixed] = mix.audio_outputs().indices().unwrap();
    let mix = rig.add(
        3,
        mix,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let (inputs, mut outputs) = io.audio();
            let source = inputs.get(direct);
            let mut planes = outputs.get_mut(mixed);
            for (channel, plane) in planes.iter_mut().enumerate() {
                plane.copy_from_slice(source.plane(channel));
            }
        }),
    );
    let source = Port::new(source, out);
    rig.audio(source, Port::new(mix, direct));
    rig.audio(source, Port::new(late, late_in));
    rig.audio(Port::new(late, late_out), Port::new(mix, delayed));
    let output = rig.output(9, map);
    rig.audio(Port::new(mix, mixed), output);
}

#[test]
fn an_audio_line_of_a_new_width_starts_silent() {
    let mut rig = Rig::new(0);
    delayed_of(&mut rig, ChannelMap::MONO);
    rig.commit();
    output(&mut rig, 48);
    // The same line source, now stereo: its ring is new, and it reads nothing of the mono one.
    for key in [1, 2, 3] {
        rig.remove(NodeKey::new(key));
    }
    rig.topology.remove(NodeKey::new(9)).unwrap();
    delayed_of(&mut rig, ChannelMap::STEREO);
    rig.commit();
    let seen = rig.render(48).remove(&NodeKey::new(9)).unwrap();
    // The new source's frames start at 48 and count from 1.
    let expected: Vec<f32> = (48..96u64)
        .map(|u| if u >= 72 { (u - 72 + 1) as f32 } else { 0.0 })
        .collect();
    assert_eq!(seen, [expected.clone(), expected]);
}

/// A rig whose source pushes at most `rate` events a block to a sink that waits `length` frames for a node of that
/// latency: a delay of `length` frames on the event wire. With a `length` of 0 the wire waits nothing and has no line.
fn event_line_rig(rate: u32, length: usize) -> Rig {
    let mut rig = Rig::new(0);
    let declaration = declare()
        .audio_output(ChannelMap::MONO)
        .event_output(FixedRate::new(rate).unwrap())
        .build()
        .unwrap();
    let [audio] = declaration.audio_outputs().indices().unwrap();
    let [events] = declaration.event_outputs().indices().unwrap();
    let source = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let (_, mut outputs) = io.audio();
            outputs.get_mut(audio).plane_mut(0).fill(0.0);
        }),
    );
    let declaration = Declaration::builder()
        .latency(Latency::new(Samples::new(length)).unwrap())
        .audio_input(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [late_in] = declaration.audio_inputs().indices().unwrap();
    let [late_out] = declaration.audio_outputs().indices().unwrap();
    let late = rig.add(
        2,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let (_, mut outputs) = io.audio();
            outputs.get_mut(late_out).plane_mut(0).fill(0.0);
        }),
    );
    let declaration = declare()
        .audio_input(ChannelMap::MONO)
        .event_input()
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [sink_audio] = declaration.audio_inputs().indices().unwrap();
    let [sink_events] = declaration.event_inputs().indices().unwrap();
    let [sink_out] = declaration.audio_outputs().indices().unwrap();
    let sink = rig.add(
        3,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let (_, mut outputs) = io.audio();
            outputs.get_mut(sink_out).plane_mut(0).fill(0.0);
        }),
    );
    rig.audio(Port::new(source, audio), Port::new(late, late_in));
    rig.audio(Port::new(late, late_out), Port::new(sink, sink_audio));
    rig.event(Port::new(source, events), Port::new(sink, sink_events));
    let output = rig.output(9, ChannelMap::MONO);
    rig.audio(Port::new(sink, sink_out), output);
    rig
}

/// The bytes the memory takes to build the instance of `event_line_rig(rate, length)`.
fn bytes_of_event_line_rig(rate: u32, length: usize) -> usize {
    let mut rig = event_line_rig(rate, length);
    let before = rig.memory().allocated();
    let instance = rig.build().unwrap();
    let taken = rig.memory().allocated() - before;
    assert!(instance.free(rig.memory()).is_ok());
    taken
}

/// An event line holds `rate * (ceil(length / block) + 1)` slots, however long the line: with a rate of 64 the slots
/// fill whole 64-byte units whatever one slot takes, so the bytes a line takes beyond a wire of no delay are `slots`
/// slots exactly, and one slot is what a step of 64 slots adds.
#[test]
fn an_event_line_has_rate_times_the_blocks_it_spans_plus_one_slots() {
    const RATE: u32 = 64;
    assert_eq!(BLOCK, 16);
    let none = bytes_of_event_line_rig(RATE, 0);
    let bytes = |length| bytes_of_event_line_rig(RATE, length);
    // From 1 to 16 frames the line spans one block: 2 * 64 slots; to 32 frames two blocks: 3 * 64; to 48: 4 * 64.
    let one_block = bytes(1) - none;
    let two_blocks = bytes(20) - none;
    assert_eq!(bytes(16) - none, one_block);
    assert_eq!(bytes(32) - none, two_blocks);
    assert_eq!(bytes(33) - none, bytes(48) - none);
    // A step of one block adds `RATE` slots, which fixes the size of a slot.
    let slot_bytes = (bytes(33) - bytes(32)) / RATE as usize;
    assert_eq!((bytes(33) - bytes(32)) % RATE as usize, 0);
    assert!(slot_bytes > 0);
    assert_eq!(one_block, 2 * RATE as usize * slot_bytes);
    assert_eq!(two_blocks, 3 * RATE as usize * slot_bytes);
    assert_eq!(bytes(33) - none, 4 * RATE as usize * slot_bytes);
    assert_eq!(bytes(64) - none, 5 * RATE as usize * slot_bytes);
    assert_eq!(bytes(65) - none, 6 * RATE as usize * slot_bytes);
}

/// A rate far past any ceiling a line once had is placed: the line takes its slots, and nothing refuses it.
#[test]
fn an_event_line_of_a_rate_of_a_million_is_placed() {
    const RATE: u32 = 1 << 20;
    let none = bytes_of_event_line_rig(RATE, 0);
    let one_block = bytes_of_event_line_rig(RATE, 16) - none;
    let two_blocks = bytes_of_event_line_rig(RATE, 17) - none;
    // A line spanning one more block holds RATE more slots.
    let slot_bytes = (two_blocks - one_block) / RATE as usize;
    assert!(slot_bytes > 0);
    assert_eq!(one_block, 2 * RATE as usize * slot_bytes);
    assert_eq!(two_blocks, 3 * RATE as usize * slot_bytes);
}
