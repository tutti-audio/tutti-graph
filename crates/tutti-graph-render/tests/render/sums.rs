//! Wires into one port sum: in source order, and a silent source adds nothing.

use crate::rig::{BLOCK, FnProcessor, Rig, declare, ramp};
use tutti_buffers::ChannelMap;
use tutti_graph_node::{AudioOutput, Io};
use tutti_graph_spec::{NodeKey, Port};

/// A mono source that writes `value(frame)` and marks its output silent when `silent`.
fn source(
    rig: &mut Rig,
    key: u64,
    silent: bool,
    value: impl Fn(u64) -> f32 + Send + 'static,
) -> Port<AudioOutput> {
    let declaration = declare().audio_output(ChannelMap::MONO).build().unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    let node = rig.add(
        key,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let frame = io.output_frame().get();
            let (_, mut outputs) = io.audio();
            for (i, sample) in outputs.get_mut(out).plane_mut(0).iter_mut().enumerate() {
                *sample = value(frame + i as u64);
            }
            if silent {
                io.mark_audio_output_silent(out);
            }
        }),
    );
    Port::new(node, out)
}

#[test]
fn wires_into_one_input_sum_and_the_node_reads_the_sum() {
    let mut rig = Rig::new(0);
    let a = source(&mut rig, 1, false, |frame| ramp(frame, 0));
    let b = source(&mut rig, 2, false, |_| 0.5);
    let declaration = declare()
        .audio_input(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [input] = declaration.audio_inputs().indices().unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    let node = rig.add(
        3,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let (inputs, mut outputs) = io.audio();
            let source = inputs.get(input);
            outputs
                .get_mut(out)
                .plane_mut(0)
                .copy_from_slice(source.plane(0));
        }),
    );
    rig.audio(a, Port::new(node, input));
    rig.audio(b, Port::new(node, input));
    let output = rig.output(9, ChannelMap::MONO);
    rig.audio(Port::new(node, out), output);
    rig.commit();
    let seen = rig.render(BLOCK * 2);
    let expected: Vec<f32> = (0..BLOCK as u64 * 2)
        .map(|f| ramp::<f32>(f, 0) + 0.5)
        .collect();
    assert_eq!(seen[&NodeKey::new(9)][0], expected);
}

#[test]
fn a_silent_source_adds_nothing_so_a_negative_zero_stays_negative() {
    let mut rig = Rig::new(0);
    let a = source(&mut rig, 1, false, |_| -0.0);
    let b = source(&mut rig, 2, true, |_| 3.0);
    let output = rig.output(9, ChannelMap::MONO);
    rig.audio(a, output);
    rig.audio(b, output);
    rig.commit();
    let seen = rig.render(BLOCK);
    assert!(
        seen[&NodeKey::new(9)][0]
            .iter()
            .all(|x| x.to_bits() == (-0.0f32).to_bits())
    );
}

#[test]
fn a_sum_of_silent_sources_reads_silence() {
    let mut rig = Rig::new(0);
    let a = source(&mut rig, 1, true, |_| 2.0);
    let b = source(&mut rig, 2, true, |_| 3.0);
    let output = rig.output(9, ChannelMap::MONO);
    rig.audio(a, output);
    rig.audio(b, output);
    rig.commit();
    let seen = rig.render(BLOCK);
    assert!(seen[&NodeKey::new(9)][0].iter().all(|x| x.to_bits() == 0));
}
