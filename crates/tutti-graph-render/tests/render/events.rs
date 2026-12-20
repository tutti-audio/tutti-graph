//! Events: they reach the input they are wired to, wires into one input merge in order, and a push
//! past a port's rate is refused and counted.

use crate::rig::{BLOCK, FnProcessor, Rig, declare};
use tutti_buffers::ChannelMap;
use tutti_events::Timed;
use tutti_graph_node::{EventInput, EventOutput, FixedRate, Io};
use tutti_graph_spec::{NodeKey, Port};
use tutti_ump::Ump;
use tutti_units::Samples;

fn tagged(offset: usize, tag: u32) -> Timed<Ump> {
    Timed {
        offset: Samples::new(offset),
        value: Ump::masked([tag, 0, 0, 0]),
    }
}

/// A source of rate `rate` that pushes `events` in its first block and counts what is refused.
fn source(rig: &mut Rig, key: u64, rate: u32, events: Vec<(usize, u32)>) -> Port<EventOutput> {
    let declaration = declare()
        .event_output(FixedRate::new(rate).unwrap())
        .build()
        .unwrap();
    let [out] = declaration.event_outputs().indices().unwrap();
    let node = rig.add(
        key,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            if io.output_frame().get() != 0 {
                return;
            }
            let mut writer = io.event_output(out);
            for &(offset, tag) in &events {
                let _ = writer.push(tagged(offset, tag));
            }
        }),
    );
    Port::new(node, out)
}

/// A sink that writes the tag of its `i`th event at frame `i` of channel 0 and its offset at frame
/// `i` of channel 1, and zeros after the last.
fn sink(rig: &mut Rig, key: u64) -> (Port<EventInput>, Port<tutti_graph_node::AudioOutput>) {
    let declaration = declare()
        .event_input()
        .audio_output(ChannelMap::STEREO)
        .build()
        .unwrap();
    let [input] = declaration.event_inputs().indices().unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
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
    let first = source(&mut rig, 1, 4, vec![(3, 11), (8, 12)]);
    let second = source(&mut rig, 2, 4, vec![(3, 21), (5, 22)]);
    let (input, out) = sink(&mut rig, 3);
    rig.event(first, input);
    rig.event(second, input);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.audio(out, output);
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
    let declaration = declare()
        .event_output(FixedRate::new(4).unwrap())
        .event_output(FixedRate::new(4).unwrap())
        .build()
        .unwrap();
    let [first, second] = declaration.event_outputs().indices().unwrap();
    let two = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            if io.output_frame().get() != 0 {
                return;
            }
            let _ = io.event_output(first).push(tagged(3, 11));
            let _ = io.event_output(second).push(tagged(3, 12));
        }),
    );
    let later = source(&mut rig, 2, 4, vec![(3, 21)]);
    let (input, out) = sink(&mut rig, 3);
    // The wires are made in the reverse of the order they merge in.
    rig.event(later, input);
    rig.event(Port::new(two, second), input);
    rig.event(Port::new(two, first), input);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.audio(out, output);
    rig.commit();
    let seen = rig.render(BLOCK);
    let channels = &seen[&NodeKey::new(9)];
    assert_eq!(channels[0][..4], [11.0, 12.0, 21.0, 0.0]);
    assert_eq!(channels[1][..3], [3.0, 3.0, 3.0]);
}

#[test]
fn a_push_past_the_rate_is_refused_and_counted_on_the_node() {
    let mut rig = Rig::new(0);
    let from = source(&mut rig, 1, 2, vec![(0, 1), (1, 2), (2, 3), (3, 4)]);
    let (input, out) = sink(&mut rig, 3);
    rig.event(from, input);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.audio(out, output);
    rig.commit();
    let seen = rig.render(BLOCK);
    assert_eq!(rig.node(from.node).refused_events(), 2);
    assert_eq!(seen[&NodeKey::new(9)][0][..3], [1.0, 2.0, 0.0]);
}

#[test]
fn an_input_with_no_wire_holds_no_event_and_a_block_with_none_is_silent() {
    let mut rig = Rig::new(0);
    let (_, out) = sink(&mut rig, 3);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.audio(out, output);
    rig.commit();
    let seen = rig.render(BLOCK);
    assert!(seen[&NodeKey::new(9)].iter().flatten().all(|x| *x == 0.0));
}

/// A source of rate `rate` that pushes an event tagged `tag` at each of `offsets` in every block,
/// then panics if `panics`.
fn every_block(
    rig: &mut Rig,
    key: u64,
    rate: u32,
    offsets: Vec<usize>,
    tag: u32,
    panics: bool,
) -> Port<EventOutput> {
    let declaration = declare()
        .event_output(FixedRate::new(rate).unwrap())
        .build()
        .unwrap();
    let [out] = declaration.event_outputs().indices().unwrap();
    let node = rig.add(
        key,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let mut writer = io.event_output(out);
            for &offset in &offsets {
                let _ = writer.push(tagged(offset, tag));
            }
            assert!(!panics, "the node fails after its pushes");
        }),
    );
    Port::new(node, out)
}

#[test]
fn events_of_three_wires_merge_with_an_empty_one_and_ties_keep_source_order() {
    let mut rig = Rig::new(0);
    let first = source(&mut rig, 1, 4, vec![(3, 11), (3, 12)]);
    let empty = source(&mut rig, 2, 4, vec![]);
    let third = source(&mut rig, 4, 4, vec![(1, 30), (3, 31)]);
    let (input, out) = sink(&mut rig, 5);
    for from in [first, empty, third] {
        rig.event(from, input);
    }
    let output = rig.output(9, ChannelMap::STEREO);
    rig.audio(out, output);
    rig.commit();
    let seen = rig.render(BLOCK);
    let channels = &seen[&NodeKey::new(9)];
    assert_eq!(channels[0][..5], [30.0, 11.0, 12.0, 31.0, 0.0]);
    assert_eq!(channels[1][..4], [1.0, 3.0, 3.0, 3.0]);
}

#[test]
fn an_event_output_holds_only_the_events_of_the_block_it_was_written_in() {
    let mut rig = Rig::new(0);
    let from = source(&mut rig, 1, 4, vec![(3, 11)]);
    let (input, out) = sink(&mut rig, 3);
    rig.event(from, input);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.audio(out, output);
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
    let from = every_block(&mut rig, 1, 2, vec![0, 0, 0], 1, false);
    let (input, out) = sink(&mut rig, 3);
    rig.event(from, input);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.audio(out, output);
    rig.commit();
    rig.render(BLOCK * 3);
    assert_eq!(rig.node(from.node).refused_events(), 3);
}

#[test]
fn a_refusal_before_a_panic_is_counted() {
    let mut rig = Rig::new(0);
    let from = every_block(&mut rig, 1, 2, vec![0, 0, 0], 1, true);
    let (input, out) = sink(&mut rig, 3);
    rig.event(from, input);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.audio(out, output);
    rig.commit();
    let seen = rig.render(BLOCK);
    assert!(rig.node(from.node).has_panicked());
    assert_eq!(rig.node(from.node).refused_events(), 1);
    // The panic silences the block: the events it pushed do not reach the sink.
    assert!(seen[&NodeKey::new(9)][0].iter().all(|&x| x == 0.0));
}

#[test]
fn a_node_skipped_while_idle_holds_no_events_at_its_outputs() {
    let mut rig = Rig::new(0);
    let declaration = declare()
        .event_output(FixedRate::new(2).unwrap())
        .build()
        .unwrap();
    let [out] = declaration.event_outputs().indices().unwrap();
    let node = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let _ = io.event_output(out).push(tagged(4, 9));
            io.report_idle();
        }),
    );
    let (input, sink_out) = sink(&mut rig, 3);
    rig.event(Port::new(node, out), input);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.audio(sink_out, output);
    rig.commit();
    let seen = rig.render(BLOCK * 2);
    let tags = &seen[&NodeKey::new(9)][0];
    assert_eq!(tags[0], 9.0);
    assert!(tags[BLOCK..].iter().all(|&x| x == 0.0), "{tags:?}");
    assert_eq!(rig.control_metrics().skipped_calls(), 1);
}

#[test]
fn an_in_place_event_port_whose_input_another_node_reads_changes_a_copy() {
    let mut rig = Rig::new(0);
    let from = source(&mut rig, 1, 2, vec![(2, 7)]);
    let declaration = declare()
        .event_in_place(FixedRate::new(1).unwrap())
        .audio_output(ChannelMap::STEREO)
        .build()
        .unwrap();
    let [port] = declaration.event_in_place().indices().unwrap();
    let [audio] = declaration.audio_outputs().indices().unwrap();
    let changer = rig.add(
        2,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let mut events = io.event_in_place(port);
            let _ = events.push(tagged(5, 8));
            let count = events.len() as f32;
            let (_, mut outputs) = io.audio();
            outputs.get_mut(audio).plane_mut(0).fill(count);
            outputs.get_mut(audio).plane_mut(1).fill(0.0);
        }),
    );
    let (input, out) = sink(&mut rig, 3);
    rig.event(from, Port::new(changer, port));
    rig.event(from, input);
    let mixed = rig.output(9, ChannelMap::STEREO);
    rig.audio(out, mixed);
    let unused = rig.output(10, ChannelMap::STEREO);
    rig.audio(Port::new(changer, audio), unused);
    rig.commit();
    let seen = rig.render(BLOCK);
    // The changer holds the source's event and its own; the sink sees the source's alone.
    assert!(seen[&NodeKey::new(10)][0].iter().all(|&x| x == 2.0));
    assert_eq!(seen[&NodeKey::new(9)][0][..2], [7.0, 0.0]);
}

#[test]
fn events_in_place_ports_and_rest_render_the_same_bits_at_any_participant_count() {
    let run = |workers| {
        let mut rig = Rig::new(workers);
        let first = every_block(&mut rig, 1, 4, vec![1, 6], 11, false);
        let second = every_block(&mut rig, 2, 4, vec![1, 9], 21, false);
        let (input, out) = sink(&mut rig, 3);
        rig.event(first, input);
        rig.event(second, input);
        let output = rig.output(9, ChannelMap::STEREO);
        rig.audio(out, output);
        let declaration = declare()
            .event_in_place(FixedRate::new(1).unwrap())
            .audio_output(ChannelMap::STEREO)
            .build()
            .unwrap();
        let [port] = declaration.event_in_place().indices().unwrap();
        let [audio] = declaration.audio_outputs().indices().unwrap();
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
        rig.event(first, Port::new(idling, port));
        let other = rig.output(10, ChannelMap::STEREO);
        rig.audio(Port::new(idling, audio), other);
        rig.commit();
        let seen = rig.render(BLOCK * 5 + 3);
        seen.values()
            .flatten()
            .flatten()
            .map(|x| x.to_bits())
            .collect::<Vec<_>>()
    };
    let serial = run(0);
    assert!(serial.iter().any(|&bits| bits != 0));
    assert_eq!(serial, run(3));
}
