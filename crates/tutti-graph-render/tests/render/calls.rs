//! A node's call: what it writes reaches the outputs, idling skips it, a panic fuses it, and the
//! renderer allocates nothing and renders the same at any participant count.

use crate::rig::{BLOCK, FnProcessor, Rig, config, empty_declaration, ramp};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use tutti_buffers::{ChannelMap, MaxBlock};
use tutti_graph_node::{Io, RenderConfig, RenderMode};
use tutti_graph_spec::{Lifetimes, NodeKey, Port};
use tutti_rt_log::Level;
use tutti_rt_seqlock::Generation;
use tutti_units::{Frame, Samples};

/// A stereo source that writes `ramp` at each output frame.
fn ramp_source(rig: &mut Rig, key: u64) -> Port<tutti_graph_node::AudioOutput> {
    let mut declaration = empty_declaration();
    let out = declaration.audio_output(ChannelMap::STEREO);
    let node = rig.add(
        key,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let frame = io.output_frame().get();
            let (_, mut outputs) = io.audio();
            let mut planes = outputs.get_mut(out);
            for (channel, plane) in planes.iter_mut().enumerate() {
                for (i, sample) in plane.iter_mut().enumerate() {
                    *sample = ramp(frame + i as u64, channel);
                }
            }
        }),
    );
    Port::new(node, out)
}

#[test]
fn a_renderer_with_no_instance_renders_no_output() {
    let mut rig = Rig::new(0);
    assert!(rig.render(BLOCK).is_empty());
    assert_eq!(rig.renderer_metrics().frames_rendered(), 0);
}

#[test]
fn a_renderer_states_its_configuration_and_the_frames_it_has_rendered() {
    let mut rig = Rig::new(0);
    assert_eq!(*rig.renderer.config(), config());
    // A block rendered with no instance does not count.
    rig.render(BLOCK);
    assert_eq!(rig.renderer.frames_rendered(), 0);
    rig.commit();
    rig.render(BLOCK * 2 + 3);
    assert_eq!(rig.renderer.frames_rendered(), (BLOCK * 2 + 3) as u64);
    rig.render(5);
    assert_eq!(rig.renderer.frames_rendered(), (BLOCK * 2 + 8) as u64);
}

#[test]
fn a_source_reaches_its_output_frame_by_frame_across_blocks_of_any_length() {
    let mut rig = Rig::new(0);
    let source = ramp_source(&mut rig, 1);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.connect_audio(source, output);
    rig.commit();
    // 2.5 blocks: the renderer cuts them as 16, 16 and 8 frames.
    let frames = BLOCK * 5 / 2;
    let seen = rig.render(frames);
    let channels = &seen[&NodeKey::new(9)];
    for (channel, plane) in channels.iter().enumerate() {
        let expected: Vec<f32> = (0..frames as u64).map(|f| ramp(f, channel)).collect();
        assert_eq!(plane, &expected, "channel {channel}");
    }
    assert_eq!(rig.renderer_metrics().frames_rendered(), frames as u64);
}

/// A rig rendering blocks of `block` frames, with a source that writes ones wired to output 9.
fn ones_rig(block: usize) -> Rig {
    let config = RenderConfig::new(
        RenderConfig::DEFAULT_SAMPLE_RATE,
        MaxBlock::new(Samples::new(block)).unwrap(),
        RenderMode::Realtime,
    );
    let mut rig = Rig::with_config(0, config);
    let mut declaration = empty_declaration();
    let out = declaration.audio_output(ChannelMap::MONO);
    let node = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            io.audio_output(out).plane_mut(0).fill(1.0);
        }),
    );
    let output = rig.output(9, ChannelMap::MONO);
    rig.connect_audio(Port::new(node, out), output);
    rig
}

#[test]
fn an_instance_is_built_for_the_block_of_the_renderer_it_is_sent_to() {
    let mut rig = ones_rig(512);
    rig.commit();
    let seen = rig.render(512);
    assert_eq!(seen[&NodeKey::new(9)], vec![vec![1.0; 512]]);
}

#[test]
fn a_renderer_refuses_an_instance_built_for_another_block() {
    let mut small = ones_rig(64);
    let mut large = ones_rig(512);
    let instance = small.build(&Lifetimes::new());
    assert!(large.control.send(Box::new(instance)).is_err());
    assert!(!large.control.is_pending());
    assert!(large.render(512).is_empty());
}

#[test]
fn the_renderer_publishes_the_ticket_of_the_instance_it_runs_once_it_runs_it() {
    let mut rig = Rig::new(0);
    let source = ramp_source(&mut rig, 1);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.connect_audio(source, output);
    let first = rig.commit();
    assert!(
        !rig.control
            .metrics()
            .running()
            .generation
            .has_reached(first)
    );
    rig.render(BLOCK);
    assert_eq!(rig.control.metrics().running().generation, first);
    let second = rig.commit();
    assert!(
        !rig.control
            .metrics()
            .running()
            .generation
            .has_reached(second)
    );
    rig.render(BLOCK);
    assert_eq!(rig.control.metrics().running().generation, second);
    assert!(second.has_reached(Generation::new(first.get())));
}

/// A node with one input and one output that writes `first` in its first call and `later` in every
/// call after it, counts its calls and reports idle.
fn add_idling_node(
    rig: &mut Rig,
    key: u64,
    first: f32,
    later: f32,
    calls: &Arc<AtomicUsize>,
) -> NodeKey {
    let mut declaration = empty_declaration();
    declaration.audio_input(ChannelMap::MONO);
    let out = declaration.audio_output(ChannelMap::MONO);
    let calls = Arc::clone(calls);
    rig.add(
        key,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let earlier = calls.fetch_add(1, Ordering::Relaxed);
            let value = if earlier == 0 { first } else { later };
            let (_, mut outputs) = io.audio();
            outputs.get_mut(out).plane_mut(0).fill(value);
            io.report_idle();
        }),
    )
}

/// A rig of one node of [`add_idling_node`], keyed 1, into the output keyed 9.
fn idling_rig(first: f32, later: f32) -> (Rig, NodeKey, Arc<AtomicUsize>) {
    let mut rig = Rig::new(0);
    let calls = Arc::new(AtomicUsize::new(0));
    let node = add_idling_node(&mut rig, 1, first, later, &calls);
    let declaration = rig.topology.declaration(node).unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    let output = rig.output(9, ChannelMap::MONO);
    rig.connect_audio(Port::new(node, out), output);
    rig.commit();
    (rig, node, calls)
}

#[test]
fn a_node_that_writes_silence_and_reports_idle_is_not_called_again() {
    let (mut rig, node, calls) = idling_rig(0.0, 0.0);
    let seen = rig.render(BLOCK * 3);
    // Its first call reports idle; its input has no wire, so the next two blocks skip it.
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(rig.control.metrics().skipped_calls(), 2);
    assert!(!rig.node_metrics(node).has_panicked());
    assert!(seen[&NodeKey::new(9)][0].iter().all(|&x| x.to_bits() == 0));
}

#[test]
fn a_node_whose_sound_ends_in_the_call_that_reports_idle_is_checked_once_and_then_skipped() {
    let (mut rig, node, calls) = idling_rig(7.0, 0.0);
    let seen = rig.render(BLOCK * 4);
    let plane = &seen[&NodeKey::new(9)][0];
    // A debug build calls it once more, in the first block that skips it, to see that it is silent.
    assert_eq!(calls.load(Ordering::Relaxed) as u64, 1 + FOUND);
    assert_eq!(rig.control.metrics().skipped_calls(), 3);
    assert_eq!(rig.node_metrics(node).idle_breaches(), 0);
    assert!(plane[..BLOCK].iter().all(|&x| x == 7.0));
    assert!(plane[BLOCK..].iter().all(|&x| x.to_bits() == 0));
}

#[test]
fn checking_a_node_that_reported_idle_over_sound_allocates_nothing() {
    let (mut rig, _, calls) = idling_rig(7.0, 0.0);
    rig.render(BLOCK);
    rig.render_without_allocating(BLOCK * 3);
    assert_eq!(calls.load(Ordering::Relaxed) as u64, 1 + FOUND);
    assert_eq!(rig.control.metrics().skipped_calls(), 3);
}

/// How many times this build finds out a node that keeps writing sound: only a debug build checks.
const FOUND: u64 = if cfg!(debug_assertions) { 1 } else { 0 };

#[test]
fn a_node_that_reports_idle_and_keeps_writing_sound_is_counted_with_no_allocation() {
    let (mut rig, node, calls) = idling_rig(1.0, 1.0);
    // The block that finds the node out is rendered inside the allocation check, as every one is.
    rig.render_without_allocating(BLOCK * 4);
    assert_eq!(calls.load(Ordering::Relaxed) as u64, 1 + FOUND);
    assert_eq!(rig.node_metrics(node).idle_breaches(), FOUND);
    assert_eq!(rig.control.metrics().skipped_calls(), 3);
    assert!(!rig.node_metrics(node).has_panicked());
}

#[test]
fn a_node_that_reports_idle_and_keeps_writing_sound_reads_silence_and_is_logged() {
    let (mut rig, node, _) = idling_rig(1.0, 1.0);
    let seen = rig.render(BLOCK * 4);
    let plane = &seen[&NodeKey::new(9)][0];
    assert!(plane[..BLOCK].iter().all(|&x| x == 1.0));
    assert!(plane[BLOCK..].iter().all(|&x| x.to_bits() == 0));
    let records = rig.records();
    assert_eq!(records.len() as u64, FOUND);
    assert!(records.iter().all(|record| {
        record.severity() == Level::ERROR
            && record.source() == node.get()
            && record.message() == "a node reported idle and wrote sound"
    }));
}

#[test]
fn a_node_that_reports_idle_and_keeps_writing_sound_in_place_is_counted() {
    let mut rig = Rig::new(0);
    let mut declaration = empty_declaration();
    let port = declaration.audio_in_place(ChannelMap::MONO);
    let node = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            io.audio_in_place(port).plane_mut(0).fill(1.0);
            io.report_idle();
        }),
    );
    let output = rig.output(9, ChannelMap::MONO);
    rig.connect_audio(Port::new(node, port), output);
    rig.commit();
    rig.render_without_allocating(BLOCK * 2);
    assert_eq!(rig.node_metrics(node).idle_breaches(), FOUND);
}

#[test]
fn an_output_the_node_marks_silent_reads_silence_whatever_it_wrote() {
    let mut rig = Rig::new(0);
    let mut declaration = empty_declaration();
    let out = declaration.audio_output(ChannelMap::MONO);
    let node = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let (_, mut outputs) = io.audio();
            outputs.get_mut(out).plane_mut(0).fill(5.0);
            io.silence_audio_output(out);
        }),
    );
    let output = rig.output(9, ChannelMap::MONO);
    rig.connect_audio(Port::new(node, out), output);
    rig.commit();
    let seen = rig.render(BLOCK);
    assert!(seen[&NodeKey::new(9)][0].iter().all(|&x| x.to_bits() == 0));
}

#[test]
fn a_node_that_panics_is_not_called_again_its_output_reads_silence_and_its_panic_is_logged() {
    let mut rig = Rig::new(0);
    let mut declaration = empty_declaration();
    let out = declaration.audio_output(ChannelMap::MONO);
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let node = rig.add(
        4,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            if counted.fetch_add(1, Ordering::Relaxed) == 1 {
                panic!("the second call panics");
            }
            let (_, mut outputs) = io.audio();
            outputs.get_mut(out).plane_mut(0).fill(1.0);
        }),
    );
    let output = rig.output(9, ChannelMap::MONO);
    rig.connect_audio(Port::new(node, out), output);
    rig.commit();
    assert!(!rig.node_metrics(node).has_panicked());
    let seen = rig.render(BLOCK * 3);
    let plane = &seen[&NodeKey::new(9)][0];
    assert!(plane[..BLOCK].iter().all(|&x| x == 1.0));
    assert!(plane[BLOCK..].iter().all(|&x| x.to_bits() == 0));
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert!(rig.node_metrics(node).has_panicked());
    let records = rig.records();
    let panics: Vec<_> = records
        .iter()
        .filter(|record| record.target() == "tutti_graph")
        .collect();
    assert_eq!(panics.len(), 1, "{records:?}");
    assert_eq!(panics[0].severity(), Level::ERROR);
    assert_eq!(panics[0].source(), node.get());
    assert_eq!(panics[0].time(), BLOCK as u64);
}

#[test]
fn a_record_a_node_logs_names_the_node_and_the_block_it_was_logged_in() {
    let mut rig = Rig::new(0);
    let mut declaration = empty_declaration();
    let out = declaration.audio_output(ChannelMap::MONO);
    let node = rig.add(
        6,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            tutti_rt_log::warn!(port = 3u64, "a warning");
            let (_, mut outputs) = io.audio();
            outputs.get_mut(out).plane_mut(0).fill(0.0);
        }),
    );
    let output = rig.output(9, ChannelMap::MONO);
    rig.connect_audio(Port::new(node, out), output);
    rig.commit();
    rig.render(BLOCK * 2);
    let records = rig.records();
    let times: Vec<u64> = records.iter().map(|record| record.time()).collect();
    assert_eq!(times, [0, BLOCK as u64], "{records:?}");
    assert!(records.iter().all(|record| record.source() == node.get()));
    assert!(records.iter().all(|record| record.message() == "a warning"));
}

/// A graph of several sources, a chain and a sum, whose samples are not round numbers.
fn add_busy_nodes(rig: &mut Rig) {
    let output = rig.output(99, ChannelMap::STEREO);
    for key in 1..=6u64 {
        let mut declaration = empty_declaration();
        let input = declaration.audio_input(ChannelMap::STEREO);
        let out = declaration.audio_output(ChannelMap::STEREO);
        let node = rig.add(
            key,
            declaration,
            FnProcessor(move |io: &mut Io<'_, '_, f32>| {
                let frame = io.output_frame().get();
                let (inputs, mut outputs) = io.audio();
                let source = inputs.get(input);
                let mut planes = outputs.get_mut(out);
                for (channel, plane) in planes.iter_mut().enumerate() {
                    for (i, sample) in plane.iter_mut().enumerate() {
                        let x = source.plane(channel)[i];
                        let t = (frame + i as u64) as f32 * 0.013 + key as f32 * 0.7;
                        *sample = x * 0.91 + t.sin() * 0.37;
                    }
                }
            }),
        );
        if key > 1 && key % 2 == 0 {
            rig.connect_audio(
                Port::new(NodeKey::new(key - 1), out),
                Port::new(node, input),
            );
        }
        rig.connect_audio(Port::new(node, out), output);
    }
}

#[test]
fn a_render_is_bit_identical_at_any_participant_count() {
    let mut renders = Vec::new();
    for workers in [0, 1, 3] {
        let mut rig = Rig::new(workers);
        add_busy_nodes(&mut rig);
        rig.commit();
        let seen = rig.render(BLOCK * 7 + 5);
        let bits: Vec<Vec<u32>> = seen[&NodeKey::new(99)]
            .iter()
            .map(|plane| plane.iter().map(|x| x.to_bits()).collect())
            .collect();
        renders.push(bits);
    }
    assert!(renders.iter().all(|render| *render == renders[0]));
    assert!(renders[0][0].iter().any(|&bits| bits != 0));
}

#[test]
fn rendering_allocates_and_frees_nothing() {
    for workers in [0, 2] {
        let mut rig = Rig::new(workers);
        add_busy_nodes(&mut rig);
        rig.commit();
        // The block that adopts an instance allocates nothing either.
        rig.render_without_allocating(BLOCK * 4 + 3);
        rig.commit();
        rig.render_without_allocating(BLOCK * 2);
    }
}

#[test]
fn each_output_is_lent_at_the_offset_of_its_block_in_the_call() {
    let mut rig = Rig::new(0);
    let from = ramp_source(&mut rig, 1);
    let output = rig.output(9, ChannelMap::STEREO);
    rig.connect_audio(from, output);
    rig.commit();
    let mut lent = Vec::new();
    rig.render_with(BLOCK * 2 + 5, |offset, _, planes| {
        lent.push((offset.get(), planes.frames().get()));
    });
    assert_eq!(lent, [(0, BLOCK), (BLOCK, BLOCK), (BLOCK * 2, 5)]);
}

#[test]
fn a_render_after_a_caught_panic_allocates_nothing_and_the_node_reads_silence() {
    for workers in [0, 2] {
        let mut rig = Rig::new(workers);
        let mut declaration = empty_declaration();
        let out = declaration.audio_output(ChannelMap::MONO);
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let node = rig.add(
            4,
            declaration,
            FnProcessor(move |io: &mut Io<'_, '_, f32>| {
                // What the node wrote before it panicked, or writes if it is called again, is a one.
                let (_, mut outputs) = io.audio();
                outputs.get_mut(out).plane_mut(0).fill(1.0);
                if counted.fetch_add(1, Ordering::Relaxed) == 0 {
                    panic!("the first call panics");
                }
            }),
        );
        let output = rig.output(9, ChannelMap::MONO);
        rig.connect_audio(Port::new(node, out), output);
        rig.commit();
        // The block of the panic makes its record and keeps the payload, so it is not under the gate.
        let seen = rig.render(BLOCK);
        assert!(seen[&NodeKey::new(9)][0].iter().all(|x| x.to_bits() == 0));
        assert!(rig.node_metrics(node).has_panicked(), "{workers} workers");
        for block in 0..4 {
            let mut silent = true;
            let renderer = &mut rig.renderer;
            assert_no_alloc::assert_no_alloc(|| {
                renderer.render(tutti_units::Samples::new(BLOCK), |_, _, planes| {
                    silent &= planes.plane(0).iter().all(|x| x.to_bits() == 0);
                });
            });
            assert!(silent, "block {block}, {workers} workers");
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1, "{workers} workers");
        assert!(rig.node_metrics(node).has_panicked(), "{workers} workers");
    }
}

#[test]
fn a_node_that_logs_through_the_renderer_allocates_nothing_and_its_records_reach_the_drain() {
    const BLOCKS: usize = 4;
    for workers in [0, 2] {
        let mut rig = Rig::new(workers);
        let mut declaration = empty_declaration();
        let out = declaration.audio_output(ChannelMap::MONO);
        let node = rig.add(
            6,
            declaration,
            FnProcessor(move |io: &mut Io<'_, '_, f32>| {
                // One record logged twice in a call, which count as one with a repeat, and a distinct one.
                for _ in 0..2 {
                    tutti_rt_log::warn!(port = 3u64, "a repeated warning");
                }
                tutti_rt_log::info!(port = 4u64, "a distinct note");
                let (_, mut outputs) = io.audio();
                outputs.get_mut(out).plane_mut(0).fill(0.0);
            }),
        );
        let output = rig.output(9, ChannelMap::MONO);
        rig.connect_audio(Port::new(node, out), output);
        rig.commit();
        // The block that adopts the instance is under the gate too.
        for _ in 0..BLOCKS {
            rig.render_without_allocating(BLOCK);
        }
        let records = rig.records();
        assert_eq!(records.len(), 2 * BLOCKS, "{workers} workers: {records:?}");
        let warnings: Vec<_> = records
            .iter()
            .filter(|record| record.message() == "a repeated warning")
            .collect();
        let notes = records
            .iter()
            .filter(|record| record.message() == "a distinct note")
            .count();
        assert_eq!(
            (warnings.len(), notes),
            (BLOCKS, BLOCKS),
            "{workers} workers"
        );
        assert!(warnings.iter().all(|record| record.repeats() == 1));
        assert!(records.iter().all(|record| record.source() == node.get()));
        let times: Vec<u64> = warnings.iter().map(|record| record.time()).collect();
        let blocks: Vec<u64> = (0..BLOCKS as u64)
            .map(|block| block * BLOCK as u64)
            .collect();
        assert_eq!(times, blocks, "{workers} workers");
    }
}

/// A chain whose last node panics on its first call: `1` writes one, `2` copies it, `3` panics, and the output reads `3`.
/// The values of `1` and `3` share their place in the audio arena, so the skipped node's output is the buffer a live node
/// writes a one into every block.
#[test]
fn a_skipped_nodes_outputs_read_silent_even_where_its_buffer_is_shared() {
    for workers in [0, 2] {
        let mut rig = Rig::new(workers);
        let mut ports = Vec::new();
        for key in 1..=3u64 {
            let mut builder = empty_declaration();
            let out = builder.audio_output(ChannelMap::MONO);
            let input = (key > 1).then(|| builder.audio_input(ChannelMap::MONO));
            let calls = Arc::new(AtomicUsize::new(0));
            let node = rig.add(
                key,
                builder,
                FnProcessor(move |io: &mut Io<'_, '_, f32>| {
                    let (inputs, mut outputs) = io.audio();
                    let mut planes = outputs.get_mut(out);
                    match input {
                        Some(input) => planes
                            .plane_mut(0)
                            .copy_from_slice(inputs.get(input).plane(0)),
                        None => planes.plane_mut(0).fill(1.0),
                    }
                    if key == 3 && calls.fetch_add(1, Ordering::Relaxed) == 0 {
                        panic!("the first call panics");
                    }
                }),
            );
            ports.push((
                input.map(|input| Port::new(node, input)),
                Port::new(node, out),
            ));
        }
        rig.connect_audio(ports[0].1, ports[1].0.unwrap());
        rig.connect_audio(ports[1].1, ports[2].0.unwrap());
        let output = rig.output(9, ChannelMap::MONO);
        rig.connect_audio(ports[2].1, output);
        // The plan puts the values of the first and the last node in one place.
        let plan = tutti_graph_plan::compile(
            &rig.topology,
            &tutti_graph_spec::Lifetimes::new(),
            &tutti_graph_plan::Weights::default(),
        )
        .unwrap();
        let offsets = &plan.draft().storage.audio.offsets;
        let places: std::collections::BTreeSet<_> = offsets.iter().collect();
        assert!(
            places.len() < offsets.len(),
            "no two audio values share a place: {offsets:?}"
        );
        rig.commit();
        let seen = rig.render(BLOCK);
        assert!(seen[&NodeKey::new(9)][0].iter().all(|x| x.to_bits() == 0));
        assert!(rig.node_metrics(NodeKey::new(3)).has_panicked());
        // A new instance has fresh values that read as sound until a node reports them silent: the panicked node is
        // skipped, and its output must read silent.
        rig.commit();
        for block in 0..3 {
            let mut silent = true;
            let renderer = &mut rig.renderer;
            assert_no_alloc::assert_no_alloc(|| {
                renderer.render(tutti_units::Samples::new(BLOCK), |_, _, planes| {
                    silent &= planes.plane(0).iter().all(|x| x.to_bits() == 0);
                });
            });
            assert!(silent, "block {block}, {workers} workers");
        }
    }
}

#[test]
fn the_last_instance_goes_back_to_the_control_side_when_the_renderer_is_dropped() {
    for workers in [0, 2] {
        let mut rig = Rig::new(workers);
        let from = ramp_source(&mut rig, 1);
        let output = rig.output(9, ChannelMap::STEREO);
        rig.connect_audio(from, output);
        rig.commit();
        rig.render(BLOCK);
        assert!(rig.control.take_back().is_none(), "{workers} workers");
        let Rig {
            renderer,
            mut control,
            ..
        } = rig;
        drop(renderer);
        let instance = control.take_back();
        assert!(instance.is_some(), "{workers} workers");
        assert!(control.take_back().is_none(), "{workers} workers");
    }
}

#[test]
fn a_block_that_skips_a_node_adds_no_sample_to_its_call_time() {
    let mut rig = Rig::new(0);
    let mut declaration = empty_declaration();
    declaration.audio_input(ChannelMap::MONO);
    let out = declaration.audio_output(ChannelMap::MONO);
    let node = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            // The call lasts until the clock has moved, so the measurement around it is never zero.
            let start = web_time::Instant::now();
            while start.elapsed().is_zero() {
                std::hint::spin_loop();
            }
            let (_, mut outputs) = io.audio();
            outputs.get_mut(out).plane_mut(0).fill(0.0);
            io.report_idle();
        }),
    );
    let output = rig.output(9, ChannelMap::MONO);
    rig.connect_audio(Port::new(node, out), output);
    rig.commit();
    assert_eq!(rig.node_metrics(node).last_call_time().get(), 0.0);
    // The first block calls the node, which reports idle on an input with no wire.
    rig.render(BLOCK);
    let measured = rig.node_metrics(node).last_call_time().get();
    assert!(measured > 0.0);
    // The next blocks skip it: the reading is the one sample it has.
    rig.render(BLOCK * 3);
    assert_eq!(rig.control.metrics().skipped_calls(), 3);
    assert_eq!(
        rig.node_metrics(node).last_call_time().get().to_bits(),
        measured.to_bits()
    );
}

#[test]
fn every_block_publishes_a_call_time_of_at_least_the_time_the_call_lasted() {
    // The call in block `k` (from 1) lasts at least `2k` milliseconds, so the reading after it is at
    // least that: a measurement that skipped a block would still read the shorter call before it,
    // and one that missed the call would read less.
    let blocks = Arc::new(AtomicU64::new(0));
    let mut rig = Rig::new(0);
    let mut declaration = empty_declaration();
    let out = declaration.audio_output(ChannelMap::MONO);
    let calls = Arc::clone(&blocks);
    let node = rig.add(
        1,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            let k = calls.fetch_add(1, Ordering::Relaxed) + 1;
            let lasts = std::time::Duration::from_millis(2 * k);
            let start = web_time::Instant::now();
            while start.elapsed() < lasts {
                std::hint::spin_loop();
            }
            let (_, mut outputs) = io.audio();
            outputs.get_mut(out).plane_mut(0).fill(1.0);
        }),
    );
    let output = rig.output(9, ChannelMap::MONO);
    rig.connect_audio(Port::new(node, out), output);
    rig.commit();
    for k in 1..=4u32 {
        rig.render(BLOCK);
        let reading = rig.node_metrics(node).last_call_time().get();
        let floor = f64::from(2 * k) / 1000.0;
        assert!(
            reading >= floor,
            "block {k}: {reading} s, less than {floor} s"
        );
    }
    assert_eq!(blocks.load(Ordering::Relaxed), 4);
}

/// What a [`WakingNode`] node is told and what it saw.
#[derive(Default)]
struct WakeProbe {
    wakes: AtomicBool,
    idles: AtomicBool,
    asks: AtomicUsize,
    calls: AtomicUsize,
}

impl WakeProbe {
    fn asks_and_calls(&self) -> (usize, usize) {
        (
            self.asks.load(Ordering::Relaxed),
            self.calls.load(Ordering::Relaxed),
        )
    }
}

/// A node that writes 3 where its `wakes` flag is set and silence elsewhere, reports idle where
/// `idles` is set and answers `wakes` with its flag.
struct WakingNode {
    waker: Arc<WakeProbe>,
    out: tutti_graph_node::AudioOutput,
}

impl tutti_graph_node::Processor<f32> for WakingNode {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        self.waker.calls.fetch_add(1, Ordering::Relaxed);
        let level = if self.waker.wakes.load(Ordering::Relaxed) {
            3.0
        } else {
            0.0
        };
        io.audio_output(self.out).plane_mut(0).fill(level);
        if self.waker.idles.load(Ordering::Relaxed) {
            io.report_idle();
        }
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.waker.asks.fetch_add(1, Ordering::Relaxed);
        self.waker.wakes.load(Ordering::Relaxed)
    }
}

/// A rig of one [`WakingNode`] node, keyed 2, whose input is wired from `source` where there is one,
/// into the output keyed 9.
fn waking_rig(source: bool) -> (Rig, Arc<WakeProbe>) {
    let mut rig = Rig::new(0);
    let waker = Arc::new(WakeProbe::default());
    waker.idles.store(true, Ordering::Relaxed);
    let mut declaration = empty_declaration();
    let input = declaration.audio_input(ChannelMap::STEREO);
    let out = declaration.audio_output(ChannelMap::MONO);
    let node = rig.add(
        2,
        declaration,
        WakingNode {
            waker: Arc::clone(&waker),
            out,
        },
    );
    if source {
        let from = ramp_source(&mut rig, 1);
        rig.connect_audio(from, Port::new(node, input));
    }
    let output = rig.output(9, ChannelMap::MONO);
    rig.connect_audio(Port::new(node, out), output);
    rig.commit();
    (rig, waker)
}

#[test]
fn a_skipped_node_that_wakes_is_called_in_that_block() {
    let (mut rig, waker) = waking_rig(false);
    rig.render(BLOCK * 3);
    // The first call is made without an ask; each of the two blocks after it asks once and skips.
    assert_eq!(waker.asks_and_calls(), (2, 1));
    waker.wakes.store(true, Ordering::Relaxed);
    let seen = rig.render(BLOCK);
    assert_eq!(waker.asks_and_calls(), (3, 2));
    assert!(seen[&NodeKey::new(9)][0].iter().all(|&x| x == 3.0));
    assert_eq!(rig.control.metrics().skipped_calls(), 2);
}

#[test]
fn a_skipped_node_that_does_not_wake_stays_skipped_and_is_asked_once_a_block() {
    let (mut rig, waker) = waking_rig(false);
    rig.render(BLOCK);
    for block in 1..=4 {
        let seen = rig.render(BLOCK);
        assert_eq!(waker.asks_and_calls(), (block, 1));
        assert!(seen[&NodeKey::new(9)][0].iter().all(|x| x.to_bits() == 0));
    }
    assert_eq!(rig.control.metrics().skipped_calls(), 4);
}

#[test]
fn wakes_is_not_asked_of_a_node_that_would_be_called() {
    // A node that does not report idle.
    let (mut rig, waker) = waking_rig(false);
    waker.idles.store(false, Ordering::Relaxed);
    rig.render(BLOCK * 4);
    assert_eq!(waker.asks_and_calls(), (0, 4));
    // A node that reports idle, on an input with sound in every block.
    let (mut rig, waker) = waking_rig(true);
    rig.render(BLOCK * 4);
    assert_eq!(waker.asks_and_calls(), (0, 4));
}

#[test]
fn asking_a_node_whether_it_wakes_allocates_nothing() {
    let (mut rig, waker) = waking_rig(false);
    rig.render(BLOCK);
    rig.render_without_allocating(BLOCK);
    assert_eq!(waker.asks_and_calls(), (1, 1));
    waker.wakes.store(true, Ordering::Relaxed);
    rig.render_without_allocating(BLOCK);
    assert_eq!(waker.asks_and_calls(), (2, 2));
}

/// A node that writes silence, reports idle and panics when it is asked whether it wakes.
struct PanicsAwake(tutti_graph_node::AudioOutput);

impl tutti_graph_node::Processor<f32> for PanicsAwake {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.audio_output(self.0).plane_mut(0).fill(0.0);
        io.report_idle();
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        panic!("wakes");
    }
}

#[test]
fn a_panic_in_wakes_fuses_the_node_as_one_in_process_does() {
    let mut rig = Rig::new(0);
    let mut declaration = empty_declaration();
    let out = declaration.audio_output(ChannelMap::MONO);
    let node = rig.add(1, declaration, PanicsAwake(out));
    let output = rig.output(9, ChannelMap::MONO);
    rig.connect_audio(Port::new(node, out), output);
    rig.commit();
    rig.render(BLOCK);
    assert!(!rig.node_metrics(node).has_panicked());
    for _ in 0..2 {
        let seen = rig.render(BLOCK);
        assert!(rig.node_metrics(node).has_panicked());
        assert!(seen[&NodeKey::new(9)][0].iter().all(|x| x.to_bits() == 0));
    }
    assert_eq!(rig.records().len(), 1);
}
