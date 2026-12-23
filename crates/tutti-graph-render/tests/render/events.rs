//! Events: they reach the input they are wired to, wires into one input merge in order, and a push
//! past a port's rate is refused and counted.

use crate::rig::{BLOCK, FnProcessor, Rig, empty_declaration};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tutti_buffers::ChannelMap;
use tutti_events::Timed;
use tutti_graph_node::{EventInput, EventOutput, FixedRate, Io};
use tutti_graph_spec::{NodeKey, Port};
use tutti_rt_log::Level;
use tutti_ump::Ump;
use tutti_units::Samples;

fn tagged_event(offset: usize, tag: u32) -> Timed<Ump> {
    Timed {
        offset: Samples::new(offset),
        value: Ump::masked([tag, 0, 0, 0]),
    }
}

/// A source of rate `rate` that pushes `events` in its first block and counts what is refused.
fn add_source(rig: &mut Rig, key: u64, rate: u32, events: Vec<(usize, u32)>) -> Port<EventOutput> {
    let mut declaration = empty_declaration();
    let out = declaration.event_output(FixedRate::new(rate).unwrap());
    let node = rig.add(
        key,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            if io.output_frame().get() != 0 {
                return;
            }
            let mut writer = io.event_output(out);
            for &(offset, tag) in &events {
                let _ = writer.push(tagged_event(offset, tag));
            }
        }),
    );
    Port::new(node, out)
}

/// A sink that writes the tag of its `i`th event at frame `i` of channel 0 and its offset at frame
/// `i` of channel 1, and zeros after the last.
fn add_sink(rig: &mut Rig, key: u64) -> (Port<EventInput>, Port<tutti_graph_node::AudioOutput>) {
    let mut declaration = empty_declaration();
    let input = declaration.event_input();
    let out = declaration.audio_output(ChannelMap::STEREO);
    let node = rig.add(
        key,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let mut seen = [(0.0f32, 0.0f32); BLOCK];
            for (slot, event) in seen.iter_mut().zip(io.event_input(input).iter()) {
                *slot = (event.value.words()[0] as f32, event.offset.get() as f32);
            }
            let (_, mut outputs) = io.audio();
            let mut planes = outputs.get_mut(out);
            for (i, (tag, offset)) in seen.iter().enumerate() {
                planes.plane_mut(0)[i] = *tag;
                planes.plane_mut(1)[i] = *offset;
            }
        }),
    );
    (Port::new(node, input), Port::new(node, out))
}

#[test]
fn events_of_two_wires_merge_by_offset_and_in_source_order_at_one_offset() {
    let mut rig = Rig::new(0);
    let first = add_source(&mut rig, 1, 4, vec![(3, 11), (8, 12)]);
    let second = add_source(&mut rig, 2, 4, vec![(3, 21), (5, 22)]);
    let (input, out) = add_sink(&mut rig, 3);
    rig.connect_event(first, input);
    rig.connect_event(second, input);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.connect_audio(out, output);
    rig.commit();
    let seen = rig.render(BLOCK);
    let channels = &seen[&NodeKey::new(9)];
    assert_eq!(channels[0][..5], [11.0, 21.0, 22.0, 12.0, 0.0]);
    assert_eq!(channels[1][..4], [3.0, 3.0, 5.0, 8.0]);
}

#[test]
fn events_at_one_offset_from_two_ports_of_one_node_merge_in_the_order_of_the_ports_before_a_node_of_a_higher_key()
 {
    let mut rig = Rig::new(0);
    let mut declaration = empty_declaration();
    let first = declaration.event_output(FixedRate::new(4).unwrap());
    let second = declaration.event_output(FixedRate::new(4).unwrap());
    let two = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            if io.output_frame().get() != 0 {
                return;
            }
            let _ = io.event_output(first).push(tagged_event(3, 11));
            let _ = io.event_output(second).push(tagged_event(3, 12));
        }),
    );
    let later = add_source(&mut rig, 2, 4, vec![(3, 21)]);
    let (input, out) = add_sink(&mut rig, 3);
    // The wires are made in the reverse of the order they merge in.
    rig.connect_event(later, input);
    rig.connect_event(Port::new(two, second), input);
    rig.connect_event(Port::new(two, first), input);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.connect_audio(out, output);
    rig.commit();
    let seen = rig.render(BLOCK);
    let channels = &seen[&NodeKey::new(9)];
    assert_eq!(channels[0][..4], [11.0, 12.0, 21.0, 0.0]);
    assert_eq!(channels[1][..3], [3.0, 3.0, 3.0]);
}

#[test]
fn a_push_past_the_rate_is_refused_and_counted_on_the_node() {
    let mut rig = Rig::new(0);
    let from = add_source(&mut rig, 1, 2, vec![(0, 1), (1, 2), (2, 3), (3, 4)]);
    let (input, out) = add_sink(&mut rig, 3);
    rig.connect_event(from, input);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.connect_audio(out, output);
    rig.commit();
    let seen = rig.render(BLOCK);
    assert_eq!(rig.node_metrics(from.node).refused_events(), 2);
    assert_eq!(seen[&NodeKey::new(9)][0][..3], [1.0, 2.0, 0.0]);
}

#[test]
fn an_input_with_no_wire_holds_no_event_and_a_block_with_none_is_silent() {
    let mut rig = Rig::new(0);
    let (_, out) = add_sink(&mut rig, 3);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.connect_audio(out, output);
    rig.commit();
    let seen = rig.render(BLOCK);
    assert!(seen[&NodeKey::new(9)].iter().flatten().all(|x| *x == 0.0));
}

/// A source of rate `rate` that pushes an event tagged `tag` at each of `offsets` in every block,
/// then panics if `panics`.
fn add_repeating_source(
    rig: &mut Rig,
    key: u64,
    rate: u32,
    offsets: Vec<usize>,
    tag: u32,
    panics: bool,
) -> Port<EventOutput> {
    let mut declaration = empty_declaration();
    let out = declaration.event_output(FixedRate::new(rate).unwrap());
    let node = rig.add(
        key,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let mut writer = io.event_output(out);
            for &offset in &offsets {
                let _ = writer.push(tagged_event(offset, tag));
            }
            assert!(!panics, "the node fails after its pushes");
        }),
    );
    Port::new(node, out)
}

#[test]
fn events_of_three_wires_merge_with_an_empty_one_and_ties_keep_source_order() {
    let mut rig = Rig::new(0);
    let first = add_source(&mut rig, 1, 4, vec![(3, 11), (3, 12)]);
    let empty = add_source(&mut rig, 2, 4, vec![]);
    let third = add_source(&mut rig, 4, 4, vec![(1, 30), (3, 31)]);
    let (input, out) = add_sink(&mut rig, 5);
    for from in [first, empty, third] {
        rig.connect_event(from, input);
    }
    let output = rig.output(9, ChannelMap::STEREO);
    rig.connect_audio(out, output);
    rig.commit();
    let seen = rig.render(BLOCK);
    let channels = &seen[&NodeKey::new(9)];
    assert_eq!(channels[0][..5], [30.0, 11.0, 12.0, 31.0, 0.0]);
    assert_eq!(channels[1][..4], [1.0, 3.0, 3.0, 3.0]);
}

#[test]
fn an_event_output_holds_only_the_events_of_the_block_it_was_written_in() {
    let mut rig = Rig::new(0);
    let from = add_source(&mut rig, 1, 4, vec![(3, 11)]);
    let (input, out) = add_sink(&mut rig, 3);
    rig.connect_event(from, input);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.connect_audio(out, output);
    rig.commit();
    let seen = rig.render(BLOCK * 2);
    let tags = &seen[&NodeKey::new(9)][0];
    assert_eq!(tags[0], 11.0);
    assert!(tags[BLOCK..].iter().all(|&x| x == 0.0), "{tags:?}");
}

#[test]
fn refusals_are_counted_once_each_across_blocks() {
    let mut rig = Rig::new(0);
    // Three events at the first frame of each block, at a rate of two per block: one refused each.
    let from = add_repeating_source(&mut rig, 1, 2, vec![0, 0, 0], 1, false);
    let (input, out) = add_sink(&mut rig, 3);
    rig.connect_event(from, input);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.connect_audio(out, output);
    rig.commit();
    rig.render(BLOCK * 3);
    assert_eq!(rig.node_metrics(from.node).refused_events(), 3);
}

#[test]
fn a_refusal_before_a_panic_is_counted() {
    let mut rig = Rig::new(0);
    let from = add_repeating_source(&mut rig, 1, 2, vec![0, 0, 0], 1, true);
    let (input, out) = add_sink(&mut rig, 3);
    rig.connect_event(from, input);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.connect_audio(out, output);
    rig.commit();
    let seen = rig.render(BLOCK);
    assert!(rig.node_metrics(from.node).has_panicked());
    assert_eq!(rig.node_metrics(from.node).refused_events(), 1);
    // The panic silences the block: the events it pushed do not reach the sink.
    assert!(seen[&NodeKey::new(9)][0].iter().all(|&x| x == 0.0));
}

#[test]
fn a_node_skipped_while_idle_holds_no_events_at_its_outputs() {
    let mut rig = Rig::new(0);
    let mut declaration = empty_declaration();
    let out = declaration.event_output(FixedRate::new(2).unwrap());
    let node = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let _ = io.event_output(out).push(tagged_event(4, 9));
            io.report_idle();
        }),
    );
    let (input, sink_out) = add_sink(&mut rig, 3);
    rig.connect_event(Port::new(node, out), input);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.connect_audio(sink_out, output);
    rig.commit();
    let seen = rig.render(BLOCK * 2);
    let tags = &seen[&NodeKey::new(9)][0];
    assert_eq!(tags[0], 9.0);
    assert!(tags[BLOCK..].iter().all(|&x| x == 0.0), "{tags:?}");
    assert_eq!(rig.renderer_metrics().skipped_calls(), 1);
}

#[test]
fn an_in_place_event_port_whose_input_another_node_reads_changes_a_copy() {
    let mut rig = Rig::new(0);
    let from = add_source(&mut rig, 1, 2, vec![(2, 7)]);
    let mut declaration = empty_declaration();
    let port = declaration.event_in_place(FixedRate::new(1).unwrap());
    let audio = declaration.audio_output(ChannelMap::STEREO);
    let changer = rig.add(
        2,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let mut events = io.event_in_place(port);
            let _ = events.push(tagged_event(5, 8));
            let count = events.len() as f32;
            let (_, mut outputs) = io.audio();
            outputs.get_mut(audio).plane_mut(0).fill(count);
            outputs.get_mut(audio).plane_mut(1).fill(0.0);
        }),
    );
    let (input, out) = add_sink(&mut rig, 3);
    rig.connect_event(from, Port::new(changer, port));
    rig.connect_event(from, input);
    let mixed = rig.output(9, ChannelMap::STEREO);
    rig.connect_audio(out, mixed);
    let unused = rig.output(10, ChannelMap::STEREO);
    rig.connect_audio(Port::new(changer, audio), unused);
    rig.commit();
    let seen = rig.render(BLOCK);
    // The changer holds the source's event and its own; the sink sees the source's alone.
    assert!(seen[&NodeKey::new(10)][0].iter().all(|&x| x == 2.0));
    assert_eq!(seen[&NodeKey::new(9)][0][..2], [7.0, 0.0]);
}

#[test]
fn an_idle_in_place_event_port_and_merged_events_render_the_same_bits_at_any_participant_count() {
    let render = |workers| {
        let mut rig = Rig::new(workers);
        let first = add_repeating_source(&mut rig, 1, 4, vec![1, 6], 11, false);
        let second = add_repeating_source(&mut rig, 2, 4, vec![1, 9], 21, false);
        let (input, out) = add_sink(&mut rig, 3);
        rig.connect_event(first, input);
        rig.connect_event(second, input);
        let output = rig.output(9, ChannelMap::STEREO);
        rig.connect_audio(out, output);
        let mut declaration = empty_declaration();
        let port = declaration.event_in_place(FixedRate::new(1).unwrap());
        let audio = declaration.audio_output(ChannelMap::STEREO);
        let idling = rig.add(
            4,
            declaration,
            FnProcessor(move |io: &mut Io<'_, '_, f32>| {
                let count = io.event_in_place(port).len() as f32;
                let (_, mut outputs) = io.audio();
                outputs.get_mut(audio).plane_mut(0).fill(count);
                outputs.get_mut(audio).plane_mut(1).fill(-count);
                io.report_idle();
            }),
        );
        rig.connect_event(first, Port::new(idling, port));
        let other = rig.output(10, ChannelMap::STEREO);
        rig.connect_audio(Port::new(idling, audio), other);
        rig.commit();
        let seen = rig.render(BLOCK * 5 + 3);
        seen.values()
            .flatten()
            .flatten()
            .map(|x| x.to_bits())
            .collect::<Vec<_>>()
    };
    let serial = render(0);
    assert!(serial.iter().any(|&bits| bits != 0));
    assert_eq!(serial, render(3));
}

/// How many times a debug build finds out a node: a release build checks nothing.
const FOUND: u64 = if cfg!(debug_assertions) { 1 } else { 0 };

/// A rig of a node keyed 1, into a sink of [`add_sink`] into the output keyed 9. The node's event
/// output has rate 1; in each call it counts the call, pushes an event tagged 9 at offset `o` for
/// the entry `(f, o)` of `pushes` whose frame `f` starts the block, and reports idle.
fn idling_source(pushes: &'static [(u64, usize)]) -> (Rig, NodeKey, Arc<AtomicUsize>) {
    let mut rig = Rig::new(0);
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let mut declaration = empty_declaration();
    let out = declaration.event_output(FixedRate::new(1).unwrap());
    let node = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            counted.fetch_add(1, Ordering::Relaxed);
            let frame = io.output_frame().get();
            if let Some(&(_, offset)) = pushes.iter().find(|(f, _)| *f == frame) {
                let _ = io.event_output(out).push(tagged_event(offset, 9));
            }
            io.report_idle();
        }),
    );
    let (input, sink_out) = add_sink(&mut rig, 3);
    rig.connect_event(Port::new(node, out), input);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.connect_audio(sink_out, output);
    rig.commit();
    (rig, node, calls)
}

/// The frames of `tags` that hold an event's tag.
fn tagged_frames(tags: &[f32]) -> Vec<usize> {
    (0..tags.len()).filter(|&i| tags[i] != 0.0).collect()
}

#[test]
fn a_node_that_reports_idle_and_then_gives_an_event_is_counted_with_no_allocation() {
    let (mut rig, node, calls) = idling_source(&[(BLOCK as u64, 4)]);
    rig.render_without_allocating(BLOCK * 4);
    assert_eq!(calls.load(Ordering::Relaxed) as u64, 1 + FOUND);
    assert_eq!(rig.node_metrics(node).idle_breaches(), FOUND);
    assert_eq!(rig.control.metrics().skipped_calls(), 3);
    assert_eq!(rig.node_metrics(node).refused_events(), 0);
}

#[test]
fn the_event_of_a_node_checked_while_idle_reaches_no_input_and_is_logged() {
    let (mut rig, node, _) = idling_source(&[(BLOCK as u64, 4)]);
    let seen = rig.render(BLOCK * 4);
    assert_eq!(tagged_frames(&seen[&NodeKey::new(9)][0]), [0usize; 0]);
    let records = rig.records();
    assert_eq!(records.len() as u64, FOUND);
    assert!(records.iter().all(|record| {
        record.severity() == Level::ERROR
            && record.source() == node.get()
            && record.message() == "a node reported idle and gave an event"
    }));
}

#[test]
fn a_node_that_gives_its_last_event_as_it_reports_idle_is_checked_once_and_not_counted() {
    let (mut rig, node, calls) = idling_source(&[(0, 4)]);
    let seen = rig.render(BLOCK * 4);
    // A debug build calls it once more, in the first block that skips it, to see that it gives none.
    assert_eq!(calls.load(Ordering::Relaxed) as u64, 1 + FOUND);
    assert_eq!(rig.node_metrics(node).idle_breaches(), 0);
    assert_eq!(rig.control.metrics().skipped_calls(), 3);
    assert_eq!(tagged_frames(&seen[&NodeKey::new(9)][0]), [0]);
    assert!(rig.records().is_empty());
}

/// A node keyed 2 with no input that gives an event to the node keyed 1 in the block that starts at
/// `frame`, which wakes it.
fn wake_at(rig: &mut Rig, to: Port<EventInput>, frame: u64) {
    let mut declaration = empty_declaration();
    let out = declaration.event_output(FixedRate::new(1).unwrap());
    let node = rig.add(
        2,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            if io.output_frame().get() == frame {
                let _ = io.event_output(out).push(tagged_event(0, 1));
            }
        }),
    );
    rig.connect_event(Port::new(node, out), to);
}

/// A rig as [`idling_source`], whose node also has an event input that [`wake_at`] feeds in the
/// block that starts at `wake`.
fn woken_source(pushes: &'static [(u64, usize)], wake: u64) -> (Rig, NodeKey) {
    let mut rig = Rig::new(0);
    let mut declaration = empty_declaration();
    let input = declaration.event_input();
    let out = declaration.event_output(FixedRate::new(1).unwrap());
    let node = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let frame = io.output_frame().get();
            if let Some(&(_, offset)) = pushes.iter().find(|(f, _)| *f == frame) {
                let _ = io.event_output(out).push(tagged_event(offset, 9));
            }
            io.report_idle();
        }),
    );
    wake_at(&mut rig, Port::new(node, input), wake);
    let (sink_in, sink_out) = add_sink(&mut rig, 3);
    rig.connect_event(Port::new(node, out), sink_in);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.connect_audio(sink_out, output);
    rig.commit();
    (rig, node)
}

#[test]
fn an_event_discarded_by_the_check_takes_no_room_of_the_ports_rate() {
    // The check of the second block pushes at frame 24; the node is woken in the third, and its
    // push at frame 36 is less than a window of the rate after that.
    let (mut rig, node) = woken_source(&[(16, 8), (32, 4)], 32);
    let seen = rig.render(BLOCK * 3);
    assert_eq!(tagged_frames(&seen[&NodeKey::new(9)][0]), [2 * BLOCK]);
    assert_eq!(rig.node_metrics(node).refused_events(), 0);
    assert_eq!(rig.node_metrics(node).idle_breaches(), FOUND);
}

#[test]
fn an_event_the_rate_refuses_in_a_check_is_counted() {
    // Blocks of 4 frames: the checks push at frames 4 and 12, less than a window apart, so the
    // second push is past the rate of the ports the checks use.
    let (mut rig, node) = woken_source(&[(4, 0), (12, 0)], 8);
    for _ in 0..4 {
        rig.render(4);
    }
    assert_eq!(rig.node_metrics(node).idle_breaches(), 2 * FOUND);
    assert_eq!(rig.node_metrics(node).refused_events(), 0);
}

#[test]
fn a_node_that_reports_idle_and_then_gives_an_event_in_place_is_counted() {
    let mut rig = Rig::new(0);
    let mut declaration = empty_declaration();
    let port = declaration.event_in_place(FixedRate::new(1).unwrap());
    let node = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            if io.output_frame().get() != 0 {
                let _ = io.event_in_place(port).push(tagged_event(4, 9));
            }
            io.report_idle();
        }),
    );
    let (input, sink_out) = add_sink(&mut rig, 3);
    rig.connect_event(Port::new(node, port), input);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.connect_audio(sink_out, output);
    rig.commit();
    rig.render_without_allocating(BLOCK * 3);
    assert_eq!(rig.node_metrics(node).idle_breaches(), FOUND);
}
