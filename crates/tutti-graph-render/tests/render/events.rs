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
