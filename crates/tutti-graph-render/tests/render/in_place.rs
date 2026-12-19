//! In-place ports: the node reads its input in the memory it writes, a port with no wire starts from
//! zeros, and a source read elsewhere too is copied first so its other readers see it unchanged.

use crate::rig::{BLOCK, FnProcessor, Rig, declare};
use tutti_buffers::ChannelMap;
use tutti_events::Timed;
use tutti_graph_node::{AudioInPlace, FixedRate, Io};
use tutti_graph_spec::{NodeKey, Port};
use tutti_ump::Ump;
use tutti_units::Samples;

/// A node with one mono in-place audio port that adds `1.0` to each sample.
fn add_one(rig: &mut Rig, key: u64) -> Port<AudioInPlace> {
    let declaration = declare().audio_in_place(ChannelMap::MONO).build().unwrap();
    let [port] = declaration.audio_in_place().indices().unwrap();
    let node = rig.add(
        key,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            for sample in io.audio_in_place(port).plane_mut(0) {
                *sample += 1.0;
            }
        }),
    );
    Port::new(node, port)
}

/// A mono source that writes `value`.
fn constant(rig: &mut Rig, key: u64, value: f32) -> Port<tutti_graph_node::AudioOutput> {
    let declaration = declare().audio_output(ChannelMap::MONO).build().unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    let node = rig.add(
        key,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let (_, mut outputs) = io.audio();
            outputs.get_mut(out).plane_mut(0).fill(value);
        }),
    );
    Port::new(node, out)
}

#[test]
fn an_in_place_port_with_no_wire_starts_from_zeros() {
    let mut rig = Rig::new(0);
    let port = add_one(&mut rig, 1);
    let output = rig.output(9, ChannelMap::MONO);
    rig.audio(port, output);
    rig.commit();
    let seen = rig.render(BLOCK * 2);
    assert!(seen[&NodeKey::new(9)][0].iter().all(|&x| x == 1.0));
}

#[test]
fn an_in_place_port_changes_its_input_and_another_reader_of_the_source_sees_it_unchanged() {
    let mut rig = Rig::new(0);
    let source = constant(&mut rig, 1, 2.0);
    let port = add_one(&mut rig, 2);
    rig.audio(source, port);
    let changed = rig.output(8, ChannelMap::MONO);
    let unchanged = rig.output(9, ChannelMap::MONO);
    rig.audio(port, changed);
    rig.audio(source, unchanged);
    rig.commit();
    let seen = rig.render(BLOCK);
    assert!(seen[&NodeKey::new(8)][0].iter().all(|&x| x == 3.0));
    assert!(seen[&NodeKey::new(9)][0].iter().all(|&x| x == 2.0));
}

#[test]
fn an_in_place_event_port_holds_its_input_events_and_the_ones_it_adds() {
    let mut rig = Rig::new(0);
    let source_declaration = declare()
        .event_output(FixedRate::new(2).unwrap())
        .build()
        .unwrap();
    let [out] = source_declaration.event_outputs().indices().unwrap();
    let source = rig.add(
        1,
        source_declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let mut writer = io.event_output(out);
            let _ = writer.push(Timed {
                offset: Samples::new(2),
                value: Ump::masked([7, 0, 0, 0]),
            });
        }),
    );
    // The node adds one event of its own to what it holds, and writes how many it holds as audio.
    let declaration = declare()
        .event_in_place(FixedRate::new(1).unwrap())
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [port] = declaration.event_in_place().indices().unwrap();
    let [audio] = declaration.audio_outputs().indices().unwrap();
    let node = rig.add(
        2,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let mut events = io.event_in_place(port);
            let _ = events.push(Timed {
                offset: Samples::new(5),
                value: Ump::masked([8, 0, 0, 0]),
            });
            let stored = events.len() as f32;
            let (_, mut outputs) = io.audio();
            outputs.get_mut(audio).plane_mut(0).fill(stored);
        }),
    );
    rig.event(Port::new(source, out), Port::new(node, port));
    let output = rig.output(9, ChannelMap::MONO);
    rig.audio(Port::new(node, audio), output);
    rig.commit();
    let seen = rig.render(BLOCK);
    assert!(seen[&NodeKey::new(9)][0].iter().all(|&x| x == 2.0));
    assert_eq!(rig.node(node).refused_events(), 0);
}

#[test]
fn an_in_place_port_skipped_while_idle_reads_its_output_again_once_it_is_called() {
    let mut rig = Rig::new(0);
    // A source silent for its first two blocks, then 2.0.
    let declaration = declare().audio_output(ChannelMap::MONO).build().unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    let source = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let quiet = io.output_frame().get() < 2 * BLOCK as u64;
            let (_, mut outputs) = io.audio();
            outputs.get_mut(out).plane_mut(0).fill(2.0);
            if quiet {
                io.silence_audio_output(out);
            }
        }),
    );
    // A node that adds 1.0 in place and reports idle after each call.
    let declaration = declare().audio_in_place(ChannelMap::MONO).build().unwrap();
    let [port] = declaration.audio_in_place().indices().unwrap();
    let node = rig.add(
        2,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            for sample in io.audio_in_place(port).plane_mut(0) {
                *sample += 1.0;
            }
            io.report_idle();
        }),
    );
    rig.audio(Port::new(source, out), Port::new(node, port));
    let output = rig.output(9, ChannelMap::MONO);
    rig.audio(Port::new(node, port), output);
    rig.commit();
    let seen = rig.render(BLOCK * 3);
    let plane = &seen[&NodeKey::new(9)][0];
    // Called on silence, skipped while idle on silence, called again on sound.
    assert!(plane[..BLOCK].iter().all(|&x| x == 1.0));
    assert!(plane[BLOCK..2 * BLOCK].iter().all(|&x| x.to_bits() == 0));
    assert!(plane[2 * BLOCK..].iter().all(|&x| x == 3.0));
}
