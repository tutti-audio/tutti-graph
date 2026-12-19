//! An instance's memory: it takes its ranges when it is built, gives them back when freed, and takes
//! none when the memory refuses one.

use crate::rig::{BLOCK, FnProcessor, Rig, declare};
use tutti_buffers::ChannelMap;
use tutti_graph_memory::AllocError;
use tutti_graph_node::Io;
use tutti_graph_render::BuildError;
use tutti_graph_spec::Port;

fn graph(rig: &mut Rig) {
    let declaration = declare().audio_output(ChannelMap::STEREO).build().unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    let node = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let (_, mut outputs) = io.audio();
            for plane in outputs.get_mut(out).iter_mut() {
                plane.fill(0.25);
            }
        }),
    );
    let output = rig.output(9, ChannelMap::STEREO);
    rig.audio(Port::new(node, out), output);
}

#[test]
fn an_instance_the_renderer_replaced_gives_its_ranges_back_when_freed() {
    let mut rig = Rig::new(0);
    graph(&mut rig);
    rig.commit();
    rig.render(BLOCK);
    let one = rig.memory().allocated();
    assert!(one > 0);
    rig.commit();
    assert_eq!(rig.memory().allocated(), 2 * one);
    rig.render(BLOCK);
    rig.free_returned();
    assert_eq!(rig.memory().allocated(), one);
}

#[test]
fn an_instance_the_memory_cannot_place_is_refused_and_takes_nothing() {
    let mut rig = Rig::new(0);
    graph(&mut rig);
    rig.memory().set_limit(Some(64));
    let refused = rig.build();
    assert!(
        matches!(refused, Err(BuildError::Alloc(AllocError::NoRoom { .. }))),
        "{refused:?}"
    );
    assert_eq!(rig.memory().allocated(), 0);
}

#[test]
fn a_plan_node_with_no_state_is_refused_by_name_before_any_memory_is_taken() {
    let mut rig = Rig::new(0);
    let declaration = declare().audio_output(ChannelMap::MONO).build().unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    let node = rig.add(4, declaration, FnProcessor(|_: &mut Io<'_, '_, f32>| {}));
    let output = rig.output(9, ChannelMap::MONO);
    rig.audio(tutti_graph_spec::Port::new(node, out), output);
    rig.forget_state(node);
    let before = rig.memory().allocated();
    let refused = rig.build();
    assert!(matches!(refused, Err(BuildError::MissingNode(key)) if key == node));
    assert_eq!(rig.memory().allocated(), before);
}

#[test]
fn an_instance_freed_into_another_memory_comes_back_whole_and_frees_in_its_own() {
    let mut rig = Rig::new(0);
    graph(&mut rig);
    let before = rig.memory().allocated();
    let instance = rig.build().unwrap();
    let mut other = tutti_graph_memory::Memory::new();
    let refused = instance.free(&mut other).unwrap_err();
    assert!(
        rig.memory().allocated() > before,
        "its ranges are still taken"
    );
    refused.free(rig.memory()).unwrap();
    assert_eq!(rig.memory().allocated(), before);
}
