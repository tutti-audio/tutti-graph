//! The records nodes log, read from the drain.

use crate::rig::{BLOCK, PremadeNode, add_speaker, declaration_with_latency, graph, render};
use tutti_graph::GraphParts;
use tutti_graph::log::{Level, LevelFilter};
use tutti_graph::{ChannelMap, NodeKey, Port};

/// Adds under `key` a mono source that logs one warning per call.
fn add_warning_source(
    graph: &mut tutti_graph::Graph<f32>,
    key: u64,
) -> Port<tutti_graph::AudioOutput> {
    let mut declaration = declaration_with_latency(0);
    let out = declaration.audio_output(ChannelMap::MONO);
    graph
        .add(
            NodeKey::new(key),
            PremadeNode::new(declaration, move |io| {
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
    let (mut graph, mut renderer, log) = graph();
    let source = add_warning_source(&mut graph, 1);
    add_speaker(&mut graph, 9, source);
    graph.commit().unwrap();
    render(&mut renderer, BLOCK * 3, 9);
    // What an iterator has not yielded stays for the next one.
    let mut records: Vec<_> = log.try_iter().take(1).collect();
    records.extend(log.try_iter());
    assert!(records.iter().all(|record| record.source() == 1));
    let times: Vec<u64> = records.iter().map(|record| record.time()).collect();
    assert_eq!(times, [0, BLOCK as u64, 2 * BLOCK as u64]);
    assert_eq!(log.try_iter().count(), 0);
    assert_eq!(log.lost().ring_full, 0);
}

/// The levels of the records of one block of a node that logs at three levels.
fn recorded_levels(set: Option<LevelFilter>) -> Vec<Level> {
    let (mut graph, mut renderer, log) = graph();
    if let Some(level) = set {
        log.set_max_level(level);
    }
    let mut declaration = declaration_with_latency(0);
    let out = declaration.audio_output(ChannelMap::MONO);
    graph
        .add(
            NodeKey::new(1),
            PremadeNode::new(declaration, move |io| {
                tutti_rt_log::error!("an error");
                tutti_rt_log::warn!("a warning");
                tutti_rt_log::info!("a note");
                let (_, mut outputs) = io.audio();
                outputs.get_mut(out).plane_mut(0).fill(0.0);
            }),
        )
        .unwrap();
    add_speaker(&mut graph, 9, Port::new(NodeKey::new(1), out));
    graph.commit().unwrap();
    render(&mut renderer, BLOCK, 9);
    log.try_iter().map(|record| record.severity()).collect()
}

#[test]
fn the_audio_thread_logs_at_the_level_the_app_set_and_at_warn_before_that() {
    assert_eq!(recorded_levels(None), [Level::ERROR, Level::WARN]);
    assert_eq!(
        recorded_levels(Some(LevelFilter::INFO)),
        [Level::ERROR, Level::WARN, Level::INFO]
    );
    assert_eq!(recorded_levels(Some(LevelFilter::ERROR)), [Level::ERROR]);
    assert!(recorded_levels(Some(LevelFilter::OFF)).is_empty());
}

#[test]
fn a_ring_past_its_capacity_counts_what_it_refused() {
    let GraphParts {
        mut graph,
        mut renderer,
        log,
        ..
    } = tutti_graph::Graph::<f32>::builder()
        .workers(0)
        .log_capacity(2)
        .max_block(crate::rig::max_block(crate::rig::BLOCK))
        .build()
        .unwrap();
    log.set_max_level(LevelFilter::WARN);
    let source = add_warning_source(&mut graph, 1);
    add_speaker(&mut graph, 9, source);
    graph.commit().unwrap();
    render(&mut renderer, BLOCK * 5, 9);
    assert_eq!(log.try_iter().count(), 2);
    assert_eq!(log.lost().ring_full, 3);
}

/// Adds under `key` a mono source that logs five distinct warnings in each call: one more than a call's batch holds.
fn add_five_warnings_source(
    graph: &mut tutti_graph::Graph<f32>,
    key: u64,
) -> Port<tutti_graph::AudioOutput> {
    assert_eq!(tutti_rt_log::BATCH_CAPACITY, 4);
    let mut declaration = declaration_with_latency(0);
    let out = declaration.audio_output(ChannelMap::MONO);
    graph
        .add(
            NodeKey::new(key),
            PremadeNode::new(declaration, move |io| {
                tutti_rt_log::warn!(channel = 0u32, "first");
                tutti_rt_log::warn!(channel = 1u32, "second");
                tutti_rt_log::warn!(channel = 2u32, "third");
                tutti_rt_log::warn!(channel = 3u32, "fourth");
                tutti_rt_log::warn!(channel = 4u32, "fifth");
                let (_, mut outputs) = io.audio();
                outputs.get_mut(out).plane_mut(0).fill(0.0);
            }),
        )
        .unwrap();
    Port::new(NodeKey::new(key), out)
}

#[test]
fn a_fifth_distinct_record_in_one_node_call_is_counted_lost() {
    let (mut graph, mut renderer, log) = graph();
    log.set_max_level(LevelFilter::WARN);
    let source = add_five_warnings_source(&mut graph, 1);
    add_speaker(&mut graph, 9, source);
    graph.commit().unwrap();
    render(&mut renderer, BLOCK, 9);
    let channels: Vec<_> = log.try_iter().map(|record| record.fields()[0].1).collect();
    assert_eq!(
        channels,
        (0..tutti_rt_log::BATCH_CAPACITY as u32)
            .map(tutti_rt_log::Value::from)
            .collect::<Vec<_>>()
    );
    assert_eq!(log.lost().batch_full, 1);
    assert_eq!(log.lost().ring_full, 0);
    // The count is cumulative: a second block loses one more and nothing resets it on read.
    render(&mut renderer, BLOCK, 9);
    assert_eq!(log.try_iter().count(), tutti_rt_log::BATCH_CAPACITY);
    assert_eq!(log.lost().batch_full, 2);
    assert_eq!(log.lost().ring_full, 0);
}
