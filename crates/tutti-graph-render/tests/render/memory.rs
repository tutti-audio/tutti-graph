//! An instance's memory: it takes its ranges when it is built, gives them back when freed, and takes
//! none when the memory refuses one.

use crate::rig::{BLOCK, FnProcessor, Rig, declare};
use tutti_buffers::ChannelMap;
use tutti_graph_memory::AllocError;
use tutti_graph_node::Io;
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
        matches!(refused, Err(AllocError::NoRoom { .. })),
        "{refused:?}"
    );
    assert_eq!(rig.memory().allocated(), 0);
}
