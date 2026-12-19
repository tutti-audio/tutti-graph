//! D80 (the renderer's side): an event port's rate window spans a swap of instances, so a source
//! cannot emit its rate on each side of a swap inside one window; a node new to the plan starts
//! with an empty window.

use crate::rig::{BLOCK, FnProcessor, Rig, declare};
use tutti_buffers::ChannelMap;
use tutti_events::Timed;
use tutti_graph_node::{FixedRate, Io};
use tutti_graph_spec::{NodeKey, Port};
use tutti_ump::Ump;
use tutti_units::Samples;

/// A source of rate 2 that pushes two events at the last frame of the first block and two at the
/// first frame of every later block: frames 15 and 16 are one frame apart, so the second pair is
/// past the rate in any window that holds the first.
fn source(rig: &mut Rig) -> NodeKey {
    let declaration = declare()
        .event_output(FixedRate::new(2).unwrap())
        .build()
        .unwrap();
    let [out] = declaration.event_outputs().indices().unwrap();
    // A key above the sink's, so the order of tasks is not the order of keys.
    rig.add(
        7,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let offset = if io.output_frame().get() == 0 {
                BLOCK - 1
            } else {
                0
            };
            let mut writer = io.event_output(out);
            for _ in 0..2 {
                let _ = writer.push(Timed {
                    offset: Samples::new(offset),
                    value: Ump::default(),
                });
            }
        }),
    )
}

/// A sink for the source's events, so the plan has a value to place them in.
fn sink(rig: &mut Rig, from: NodeKey) {
    let declaration = declare()
        .event_input()
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [input] = declaration.event_inputs().indices().unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    let node = rig.add(
        2,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let (_, mut outputs) = io.audio();
            outputs.get_mut(out).plane_mut(0).fill(0.0);
        }),
    );
    let source = rig.topology.declaration(from).unwrap();
    let [source_out] = source.event_outputs().indices().unwrap();
    rig.event(Port::new(from, source_out), Port::new(node, input));
    let output = rig.output(9, ChannelMap::MONO);
    rig.audio(Port::new(node, out), output);
}

#[test]
fn a_source_cannot_emit_its_rate_again_on_each_side_of_a_swap() {
    let mut rig = Rig::new(0);
    let from = source(&mut rig);
    sink(&mut rig, from);
    rig.commit();
    rig.render(BLOCK);
    assert_eq!(rig.node(from).refused_events(), 0);
    // A new instance of the same graph, adopted at frame 16: the pair at 15 is still in the window.
    rig.commit();
    rig.render(BLOCK);
    assert_eq!(rig.node(from).refused_events(), 2);
}

#[test]
fn a_node_new_to_the_plan_starts_with_an_empty_ring() {
    let mut rig = Rig::new(0);
    let from = source(&mut rig);
    sink(&mut rig, from);
    rig.commit();
    rig.render(BLOCK);
    // The source is removed and added again under its key: a new node, whose window is its own.
    rig.remove(from);
    rig.remove(NodeKey::new(2));
    rig.topology.remove(NodeKey::new(9)).unwrap();
    let again = source(&mut rig);
    sink(&mut rig, again);
    rig.commit();
    rig.render(BLOCK);
    assert_eq!(rig.node(again).refused_events(), 0);
}

#[test]
fn a_floor_sizes_the_value_but_the_node_still_pushes_only_its_rate() {
    let mut rig = Rig::new(0);
    let from = source(&mut rig);
    sink(&mut rig, from);
    let declaration = rig.topology.declaration(from).unwrap();
    let [out] = declaration.event_outputs().indices().unwrap();
    let mut floors = tutti_graph_spec::RateFloors::new();
    floors.set(Port::new(from, out), tutti_graph_node::Rate::new(5));
    rig.commit_with(&floors);
    // The second block pushes two more inside the first pair's window: refused at the rate of 2,
    // though the value has room for 5.
    rig.render(BLOCK * 2);
    assert_eq!(rig.node(from).refused_events(), 2);
}
