//! The drain of the records nodes log.

use crate::rig::{BLOCK, Prepared, declare, graph, render, speaker};
use tutti_graph::{ChannelMap, NodeKey, Port};
use tutti_rt_log::LevelFilter;

/// Adds under `key` a mono source that logs one warning per call.
fn warning(graph: &mut tutti_graph::Graph<f32>, key: u64) -> Port<tutti_graph_node::AudioOutput> {
    let declaration = declare(0).audio_output(ChannelMap::MONO).build().unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    graph
        .add(
            NodeKey::new(key),
            Prepared::new(declaration, move |io| {
                tutti_rt_log::warn!(channel = 0u32, "a warning");
                let (_, mut outputs) = io.audio();
                outputs.get_mut(out).plane_mut(0).fill(0.0);
            }),
        )
        .unwrap();
    Port::new(NodeKey::new(key), out)
}

#[test]
fn the_drain_hands_over_each_record_a_node_logged_once() {
    let (mut graph, mut renderer, mut log) = graph();
    log.set_max_level(Some(LevelFilter::WARN));
    let source = warning(&mut graph, 1);
    speaker(&mut graph, 9, source);
    graph.commit().unwrap();
    render(&mut renderer, BLOCK * 3, 9);
    let mut records = Vec::new();
    assert_eq!(log.drain_with(|record| records.push(*record)), 3);
    assert!(records.iter().all(|record| record.source() == 1));
    let times: Vec<u64> = records.iter().map(|record| record.time()).collect();
    assert_eq!(times, [0, BLOCK as u64, 2 * BLOCK as u64]);
    assert_eq!(log.drain_with(|_| {}), 0);
    assert_eq!(log.lost().ring_full, 0);
}

#[test]
fn with_no_level_fixed_the_audio_thread_logs_at_the_level_tracing_wants() {
    // No subscriber is installed in this process, so `tracing` wants nothing.
    assert_eq!(LevelFilter::current(), LevelFilter::OFF);
    let (mut graph, mut renderer, mut log) = graph();
    log.set_max_level(Some(LevelFilter::WARN));
    log.set_max_level(None);
    let source = warning(&mut graph, 1);
    speaker(&mut graph, 9, source);
    graph.commit().unwrap();
    render(&mut renderer, BLOCK * 2, 9);
    assert_eq!(log.drain(), 0);
    // Each drain sets the level again from `tracing`.
    render(&mut renderer, BLOCK * 2, 9);
    assert_eq!(log.drain(), 0);
}

#[test]
fn a_ring_past_its_capacity_counts_what_it_refused() {
    let (mut graph, mut renderer, mut log) = tutti_graph::Graph::<f32>::builder()
        .workers(0)
        .log_capacity(2)
        .build(crate::rig::config())
        .unwrap();
    log.set_max_level(Some(LevelFilter::WARN));
    let source = warning(&mut graph, 1);
    speaker(&mut graph, 9, source);
    graph.commit().unwrap();
    render(&mut renderer, BLOCK * 5, 9);
    assert_eq!(log.drain_with(|_| {}), 2);
    assert_eq!(log.lost().ring_full, 3);
}
