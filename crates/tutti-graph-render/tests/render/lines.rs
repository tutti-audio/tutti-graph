//! Delay lines: a delay reads its source a length back, a line that fits keeps
//! its ring across a swap, a longer line reads the frames before the swap from the old ring, the
//! control side frees an old ring once the audio side lets it go, and the events of a line come out
//! a length later, across a swap too.

use crate::rig::{BLOCK, FnProcessor, Rig, empty_declaration};
use tutti_buffers::ChannelMap;
use tutti_events::Timed;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, EventOutput, FixedRate, Io, Processor,
};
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

fn add_delayed_ramp(
    rig: &mut Rig,
    length: usize,
    sounds: fn(u64) -> bool,
    flag_silence: bool,
) -> Delayed {
    let mut declaration = empty_declaration();
    let out = declaration.audio_output(ChannelMap::MONO);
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
    let mut declaration = empty_declaration();
    let direct = declaration.audio_input(ChannelMap::MONO);
    let late = declaration.audio_input(ChannelMap::MONO);
    let mixed = declaration.audio_output(ChannelMap::MONO);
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
    rig.connect_audio(source, Port::new(mix, direct));
    let output = rig.output(9, ChannelMap::MONO);
    rig.connect_audio(Port::new(mix, mixed), output);
    let mut graph = Delayed {
        source,
        late_input: Port::new(mix, late),
        late_key: 0,
    };
    set_late_latency(rig, &mut graph, length);
    graph
}

/// Replaces the late node with one of latency `length`, under a new key.
fn set_late_latency(rig: &mut Rig, graph: &mut Delayed, length: usize) {
    if graph.late_key != 0 {
        rig.remove(NodeKey::new(graph.late_key));
    }
    graph.late_key = if graph.late_key == 0 {
        10
    } else {
        graph.late_key + 1
    };
    let mut declaration = Declaration::new();
    declaration.set_latency(Latency::new(Samples::new(length)).unwrap());
    let input = declaration.audio_input(ChannelMap::MONO);
    let out = declaration.audio_output(ChannelMap::MONO);
    let late = rig.add(
        graph.late_key,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let (_, mut outputs) = io.audio();
            outputs.get_mut(out).plane_mut(0).fill(0.0);
        }),
    );
    rig.connect_audio(graph.source, Port::new(late, input));
    rig.connect_audio(Port::new(late, out), graph.late_input);
}

fn always_sounds(_: u64) -> bool {
    true
}

/// The output's frames, mono.
fn render_output(rig: &mut Rig, frames: usize) -> Vec<f32> {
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
    add_delayed_ramp(&mut rig, 24, always_sounds, false);
    rig.commit();
    assert_eq!(
        render_output(&mut rig, 96),
        expected(0, 96, 24, 0..u64::MAX)
    );
    assert_eq!(rig.lines().len(), 1);
}

#[test]
fn a_shorter_line_keeps_its_ring_and_reads_the_frames_before_the_swap() {
    let mut rig = Rig::new(0);
    let mut graph = add_delayed_ramp(&mut rig, 24, always_sounds, false);
    rig.commit();
    render_output(&mut rig, 48);
    set_late_latency(&mut rig, &mut graph, 10);
    rig.commit();
    assert_eq!(rig.lines().unused_len(), 0, "the ring fits and is kept");
    assert_eq!(
        render_output(&mut rig, 48),
        expected(48, 96, 10, 0..u64::MAX)
    );
}

#[test]
fn a_longer_line_reads_the_frames_before_the_swap_from_the_old_ring() {
    let mut rig = Rig::new(0);
    let mut graph = add_delayed_ramp(&mut rig, 24, always_sounds, false);
    rig.commit();
    render_output(&mut rig, 48);
    // The old ring holds 24 + 16 frames, 8..48; a line of 30 needs 46.
    set_late_latency(&mut rig, &mut graph, 30);
    rig.commit();
    assert_eq!(rig.lines().unused_len(), 1, "the line has a new ring");
    assert_eq!(
        render_output(&mut rig, 64),
        expected(48, 112, 30, 0..u64::MAX)
    );
}

#[test]
fn a_ring_kept_by_a_shorter_line_still_reads_the_old_ring_when_the_line_grows_back() {
    let mut rig = Rig::new(0);
    let mut graph = add_delayed_ramp(&mut rig, 24, always_sounds, false);
    rig.commit();
    // The first ring holds 24 + 16 frames: 8..48 by the swap.
    render_output(&mut rig, 48);
    // A line of 40 needs a ring of 56, which reads the frames before 48 from the first.
    set_late_latency(&mut rig, &mut graph, 40);
    rig.commit();
    render_output(&mut rig, 16);
    // A line of 10 keeps the ring of 56; the block at 64 is past 48 + 10.
    set_late_latency(&mut rig, &mut graph, 10);
    rig.commit();
    render_output(&mut rig, 16);
    // A line of 40 again keeps it too, and its delay at 80 reads 40..56: 40..48 are the first ring's.
    set_late_latency(&mut rig, &mut graph, 40);
    rig.commit();
    assert_eq!(
        render_output(&mut rig, 16),
        expected(80, 96, 40, 0..u64::MAX)
    );
}

#[test]
fn a_longer_line_is_silent_only_for_the_frames_the_old_ring_no_longer_has() {
    let mut rig = Rig::new(0);
    let mut graph = add_delayed_ramp(&mut rig, 24, always_sounds, false);
    rig.commit();
    render_output(&mut rig, 48);
    // At the swap the old ring holds frames 8..48: a delay of 50 finds 8 on, and silence before.
    set_late_latency(&mut rig, &mut graph, 50);
    rig.commit();
    assert_eq!(
        render_output(&mut rig, 64),
        expected(48, 112, 50, 8..u64::MAX)
    );
}

#[test]
fn the_control_side_frees_the_old_ring_only_once_the_audio_side_has_let_it_go() {
    let mut rig = Rig::new(0);
    let mut graph = add_delayed_ramp(&mut rig, 24, always_sounds, false);
    rig.commit();
    render_output(&mut rig, 48);
    set_late_latency(&mut rig, &mut graph, 30);
    rig.commit();
    let before = rig.memory().allocated();
    // The new ring holds 30 + 16 frames, so a delay of it can reach back to the swap at 48 until the
    // block that starts at 48 + 46: it keeps the old ring through the block at 80.
    render_output(&mut rig, 48);
    rig.free_returned();
    assert_eq!(
        rig.lines().unused_len(),
        1,
        "a delay can still reach the old ring"
    );
    render_output(&mut rig, 16);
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
    let mut graph = add_delayed_ramp(&mut rig, 24, always_sounds, false);
    rig.commit();
    rig.render_without_allocating(48);
    set_late_latency(&mut rig, &mut graph, 30);
    rig.commit();
    // Through the first feed of the new ring and the block that lets the old one go.
    rig.render_without_allocating(64);
}

#[test]
fn lines_render_the_same_bits_at_any_participant_count() {
    let render = |workers| {
        let mut rig = Rig::new(workers);
        let mut graph = add_delayed_ramp(&mut rig, 24, always_sounds, false);
        rig.commit();
        let mut frames = render_output(&mut rig, 48);
        set_late_latency(&mut rig, &mut graph, 50);
        rig.commit();
        frames.extend(render_output(&mut rig, 64));
        frames.into_iter().map(f32::to_bits).collect::<Vec<_>>()
    };
    assert_eq!(render(0), render(3));
}

#[test]
fn a_delay_is_silent_exactly_when_every_frame_it_reads_was_fed_as_silence() {
    let mut rig = Rig::new(0);
    // The source sounds in frames 0..16 only; the delay of 24 reads them in the blocks at 16 and 32.
    add_delayed_ramp(&mut rig, 24, |start| start == 0, true);
    rig.commit();
    let flags: Vec<f32> = render_output(&mut rig, 5 * BLOCK)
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
    let mut declaration = empty_declaration();
    let audio = declaration.audio_output(ChannelMap::MONO);
    let events = declaration.event_output(FixedRate::new(2).unwrap());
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
    let mut declaration = empty_declaration();
    let late = declaration.audio_input(ChannelMap::MONO);
    let input = declaration.event_input();
    let out = declaration.audio_output(ChannelMap::MONO);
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
    rig.connect_event(Port::new(source, events), Port::new(sink, input));
    let output = rig.output(9, ChannelMap::MONO);
    rig.connect_audio(Port::new(sink, out), output);
    let mut graph = EventDelayed {
        audio: Delayed {
            source: Port::new(source, audio),
            late_input: Port::new(sink, late),
            late_key: 0,
        },
    };
    set_late_latency(rig, &mut graph.audio, length);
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
    let frames = render_output(&mut rig, 96);
    assert_eq!(arrivals(&frames, 0), [(29, 5), (44, 20), (61, 37)]);
}

#[test]
fn the_events_in_flight_when_a_line_gets_a_larger_list_come_out_at_the_new_length() {
    let mut rig = Rig::new(0);
    let mut graph = event_delayed(&mut rig, 24, vec![20, 30]);
    rig.commit();
    // Both events are fed before the swap at 32 and are due after it.
    assert!(arrivals(&render_output(&mut rig, 32), 0).is_empty());
    // A list of rate 2 for 24 frames holds 2 · 3 events; for 60 frames it needs 2 · 5.
    set_late_latency(&mut rig, &mut graph.audio, 60);
    rig.commit();
    assert_eq!(rig.lines().unused_len(), 1, "the line has a new list");
    let frames = render_output(&mut rig, 96);
    assert_eq!(arrivals(&frames, 32), [(80, 20), (90, 30)]);
    assert_eq!(rig.renderer_metrics().lost_line_events(), 0);
}

/// The declaration and ports of a source of rate 1.
fn one_event_source() -> (Declaration, EventOutput, AudioOutput) {
    let mut declaration = empty_declaration();
    let audio = declaration.audio_output(ChannelMap::MONO);
    let events = declaration.event_output(FixedRate::new(1).unwrap());
    (declaration, events, audio)
}

/// A processor whose first call sends one event, tagged `tag`, at the block's first frame.
fn one_event(tag: u32, events: EventOutput, audio: AudioOutput) -> impl Processor<f32> {
    let mut sent = false;
    FnProcessor(move |io: &mut Io<'_, '_, f32>| {
        {
            let (_, mut outputs) = io.audio();
            outputs.get_mut(audio).plane_mut(0).fill(0.0);
        }
        if !std::mem::replace(&mut sent, true) {
            let event = Timed {
                offset: Samples::ZERO,
                value: Ump::masked([tag, 0, 0, 0]),
            };
            assert!(io.event_output(events).push(event).is_ok());
        }
    })
}

/// A line of 16 frames from a source of rate 1 has `1 * (ceil(16 / 16) + 1) = 2` slots. A node
/// given a new state starts with an empty rate window, so five states in five blocks of one frame
/// send five events within the line's length: the line keeps the first two and loses three.
#[test]
fn a_line_loses_and_counts_each_event_past_its_slots() {
    const LENGTH: usize = 16;
    const SENT: u32 = 5;
    const SLOTS: u32 = 2;
    assert_eq!(BLOCK, 16);
    let mut rig = Rig::new(0);
    let (declaration, events, audio) = one_event_source();
    let source = rig.add(1, declaration, one_event(1, events, audio));
    let mut declaration = empty_declaration();
    let late = declaration.audio_input(ChannelMap::MONO);
    let input = declaration.event_input();
    let out = declaration.audio_output(ChannelMap::MONO);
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
    rig.connect_event(Port::new(source, events), Port::new(sink, input));
    let output = rig.output(9, ChannelMap::MONO);
    rig.connect_audio(Port::new(sink, out), output);
    let mut graph = Delayed {
        source: Port::new(source, audio),
        late_input: Port::new(sink, late),
        late_key: 0,
    };
    set_late_latency(&mut rig, &mut graph, LENGTH);

    // Blocks of one frame throughout, so no delivery holds more than the one event a block of the
    // sink takes, and every loss is the line's.
    let mut frames = Vec::new();
    for tag in 1..=SENT {
        if tag > 1 {
            let (declaration, events, audio) = one_event_source();
            rig.renew_state(source, &declaration, one_event(tag, events, audio));
        }
        rig.commit();
        frames.extend(render_output(&mut rig, 1));
    }
    for _ in 0..2 * LENGTH {
        frames.extend(render_output(&mut rig, 1));
    }

    assert_eq!(arrivals(&frames, 0), [(16, 1), (17, 2)]);
    assert_eq!(
        rig.renderer_metrics().lost_line_events(),
        u64::from(SENT - SLOTS)
    );
}

#[test]
fn a_frame_fed_as_silence_reads_as_zero_after_the_ring_comes_round() {
    let mut rig = Rig::new(0);
    // Sound in the blocks at 0 and 48 only. The ring of 24 + 16 frames puts frames 40..48 in the
    // slots of frames 0..8, so the block at 64 reads silence fed over the sound of a lap before.
    add_delayed_ramp(&mut rig, 24, |start| start == 0 || start == 48, false);
    rig.commit();
    let frames = render_output(&mut rig, 80);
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
    assert!(arrivals(&render_output(&mut rig, 32), 0).is_empty());
    // A larger list is built and never sent, so never fed; a still larger one follows it.
    set_late_latency(&mut rig, &mut graph.audio, 60);
    rig.instance().unwrap().free(rig.memory()).unwrap();
    set_late_latency(&mut rig, &mut graph.audio, 120);
    rig.commit();
    let frames = render_output(&mut rig, 192);
    assert_eq!(arrivals(&frames, 32), [(140, 20), (150, 30)]);
}

#[test]
fn frames_survive_two_larger_rings_with_no_feed_between() {
    let mut rig = Rig::new(0);
    let mut graph = add_delayed_ramp(&mut rig, 24, always_sounds, false);
    rig.commit();
    render_output(&mut rig, 48);
    set_late_latency(&mut rig, &mut graph, 30);
    rig.instance().unwrap().free(rig.memory()).unwrap();
    set_late_latency(&mut rig, &mut graph, 50);
    rig.commit();
    assert_eq!(
        render_output(&mut rig, 64),
        expected(48, 112, 50, 8..u64::MAX)
    );
}

#[test]
fn a_ring_never_fed_is_let_go_at_the_first_feed_of_the_ring_after_it() {
    let mut rig = Rig::new(0);
    let mut graph = add_delayed_ramp(&mut rig, 24, always_sounds, false);
    rig.commit();
    render_output(&mut rig, 48);
    set_late_latency(&mut rig, &mut graph, 30);
    rig.instance().unwrap().free(rig.memory()).unwrap();
    set_late_latency(&mut rig, &mut graph, 50);
    rig.commit();
    render_output(&mut rig, 16);
    rig.free_returned();
    // The first ring is still read; the one never fed is linked by nothing and freed.
    assert_eq!(rig.lines().unused_len(), 1);
}

/// A graph whose output, of `map`, is its source delayed 24 frames: the source, key 1, writes
/// `u + 1` at each of its frames `u` counted from its first call, on every channel.
fn add_delayed_ramp_with_width(rig: &mut Rig, map: ChannelMap) {
    let mut declaration = empty_declaration();
    let out = declaration.audio_output(map);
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
    let mut late = Declaration::new();
    late.set_latency(Latency::new(Samples::new(24)).unwrap());
    let late_in = late.audio_input(map);
    let late_out = late.audio_output(map);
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
    let mut mix = empty_declaration();
    let direct = mix.audio_input(map);
    let delayed = mix.audio_input(map);
    let mixed = mix.audio_output(map);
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
    rig.connect_audio(source, Port::new(mix, direct));
    rig.connect_audio(source, Port::new(late, late_in));
    rig.connect_audio(Port::new(late, late_out), Port::new(mix, delayed));
    let output = rig.output(9, map);
    rig.connect_audio(Port::new(mix, mixed), output);
}

#[test]
fn an_audio_line_of_a_new_width_starts_silent() {
    let mut rig = Rig::new(0);
    add_delayed_ramp_with_width(&mut rig, ChannelMap::MONO);
    rig.commit();
    render_output(&mut rig, 48);
    // The same line source, now stereo: its ring is new, and it reads nothing of the mono one.
    for key in [1, 2, 3] {
        rig.remove(NodeKey::new(key));
    }
    rig.topology.remove(NodeKey::new(9)).unwrap();
    add_delayed_ramp_with_width(&mut rig, ChannelMap::STEREO);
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
    let mut declaration = empty_declaration();
    let audio = declaration.audio_output(ChannelMap::MONO);
    let events = declaration.event_output(FixedRate::new(rate).unwrap());
    let source = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let (_, mut outputs) = io.audio();
            outputs.get_mut(audio).plane_mut(0).fill(0.0);
        }),
    );
    let mut declaration = Declaration::new();
    declaration.set_latency(Latency::new(Samples::new(length)).unwrap());
    let late_in = declaration.audio_input(ChannelMap::MONO);
    let late_out = declaration.audio_output(ChannelMap::MONO);
    let late = rig.add(
        2,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let (_, mut outputs) = io.audio();
            outputs.get_mut(late_out).plane_mut(0).fill(0.0);
        }),
    );
    let mut declaration = empty_declaration();
    let sink_audio = declaration.audio_input(ChannelMap::MONO);
    let sink_events = declaration.event_input();
    let sink_out = declaration.audio_output(ChannelMap::MONO);
    let sink = rig.add(
        3,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let (_, mut outputs) = io.audio();
            outputs.get_mut(sink_out).plane_mut(0).fill(0.0);
        }),
    );
    rig.connect_audio(Port::new(source, audio), Port::new(late, late_in));
    rig.connect_audio(Port::new(late, late_out), Port::new(sink, sink_audio));
    rig.connect_event(Port::new(source, events), Port::new(sink, sink_events));
    let output = rig.output(9, ChannelMap::MONO);
    rig.connect_audio(Port::new(sink, sink_out), output);
    rig
}

/// The bytes the memory takes to build the instance of `event_line_rig(rate, length)`.
fn event_line_bytes(rate: u32, length: usize) -> usize {
    let mut rig = event_line_rig(rate, length);
    let before = rig.memory().allocated();
    let instance = rig.instance().unwrap();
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
    let none = event_line_bytes(RATE, 0);
    let bytes = |length| event_line_bytes(RATE, length);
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
    let none = event_line_bytes(RATE, 0);
    let one_block = event_line_bytes(RATE, 16) - none;
    let two_blocks = event_line_bytes(RATE, 17) - none;
    // A line spanning one more block holds RATE more slots.
    let slot_bytes = (two_blocks - one_block) / RATE as usize;
    assert!(slot_bytes > 0);
    assert_eq!(one_block, 2 * RATE as usize * slot_bytes);
    assert_eq!(two_blocks, 3 * RATE as usize * slot_bytes);
}
