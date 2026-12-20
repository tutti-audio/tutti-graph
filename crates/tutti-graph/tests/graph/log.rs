//! The drain of the records nodes log.

use crate::rig::{BLOCK, Prepared, declare, graph, render, speaker};
use tutti_graph::GraphParts;
use tutti_graph::log::LevelFilter;
use tutti_graph::{ChannelMap, NodeKey, Port};

/// Adds under `key` a mono source that logs one warning per call.
fn warning(graph: &mut tutti_graph::Graph<f32>, key: u64) -> Port<tutti_graph::AudioOutput> {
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

/// A subscriber that wants events up to `0` and keeps none.
struct Wants(tracing::Level);

impl tracing::Subscriber for Wants {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() <= self.0
    }
    fn max_level_hint(&self) -> Option<LevelFilter> {
        Some(LevelFilter::from_level(self.0))
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, _: &tracing::Event<'_>) {}
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[test]
fn with_no_level_fixed_the_audio_thread_logs_at_the_level_tracing_wants() {
    // A subscriber that wants warnings: the node's warnings are made.
    tracing::subscriber::with_default(Wants(tracing::Level::WARN), || {
        assert_eq!(LevelFilter::current(), LevelFilter::WARN);
        let (mut graph, mut renderer, mut log) = graph();
        let source = warning(&mut graph, 1);
        speaker(&mut graph, 9, source);
        graph.commit().unwrap();
        render(&mut renderer, BLOCK * 2, 9);
        assert_eq!(log.drain(), 2);
    });
    // A subscriber that wants only errors: none is.
    tracing::subscriber::with_default(Wants(tracing::Level::ERROR), || {
        let (mut graph, mut renderer, mut log) = graph();
        let source = warning(&mut graph, 1);
        speaker(&mut graph, 9, source);
        graph.commit().unwrap();
        render(&mut renderer, BLOCK * 2, 9);
        assert_eq!(log.drain(), 0);
        // Each drain sets the level again from `tracing`.
        render(&mut renderer, BLOCK * 2, 9);
        assert_eq!(log.drain(), 0);
    });
}

#[test]
fn a_ring_past_its_capacity_counts_what_it_refused() {
    let GraphParts {
        mut graph,
        mut renderer,
        mut log,
        ..
    } = tutti_graph::Graph::<f32>::builder()
        .workers(0)
        .log_capacity(2)
        .max_block(crate::rig::max_block(crate::rig::BLOCK))
        .build()
        .unwrap();
    log.set_max_level(Some(LevelFilter::WARN));
    let source = warning(&mut graph, 1);
    speaker(&mut graph, 9, source);
    graph.commit().unwrap();
    render(&mut renderer, BLOCK * 5, 9);
    assert_eq!(log.drain_with(|_| {}), 2);
    assert_eq!(log.lost().ring_full, 3);
}

/// Adds under `key` a mono source that logs five distinct warnings in each call: one more than a call's batch holds.
fn five_distinct_warnings(
    graph: &mut tutti_graph::Graph<f32>,
    key: u64,
) -> Port<tutti_graph::AudioOutput> {
    assert_eq!(tutti_rt_log::BATCH_CAPACITY, 4);
    let declaration = declare(0).audio_output(ChannelMap::MONO).build().unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    graph
        .add(
            NodeKey::new(key),
            Prepared::new(declaration, move |io| {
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
    let (mut graph, mut renderer, mut log) = graph();
    log.set_max_level(Some(LevelFilter::WARN));
    let source = five_distinct_warnings(&mut graph, 1);
    speaker(&mut graph, 9, source);
    graph.commit().unwrap();
    render(&mut renderer, BLOCK, 9);
    let mut channels = Vec::new();
    let arrived = log.drain_with(|record| channels.push(record.fields()[0].1));
    assert_eq!(arrived, tutti_rt_log::BATCH_CAPACITY);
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
    assert_eq!(log.drain_with(|_| {}), tutti_rt_log::BATCH_CAPACITY);
    assert_eq!(log.lost().batch_full, 2);
    assert_eq!(log.lost().ring_full, 0);
}

/// A subscriber that wants everything and counts each call `tracing` makes into it.
struct Counting(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl Counting {
    fn bump(&self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

impl tracing::Subscriber for Counting {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        self.bump();
        true
    }
    fn max_level_hint(&self) -> Option<LevelFilter> {
        Some(LevelFilter::TRACE)
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        self.bump();
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {
        self.bump();
    }
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {
        self.bump();
    }
    fn event(&self, _: &tracing::Event<'_>) {
        self.bump();
    }
    fn enter(&self, _: &tracing::span::Id) {
        self.bump();
    }
    fn exit(&self, _: &tracing::span::Id) {
        self.bump();
    }
}

#[test]
fn a_render_makes_no_call_into_tracing_and_the_drain_makes_them() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    tracing::subscriber::with_default(Counting(calls.clone()), || {
        let (mut graph, mut renderer, mut log) = graph();
        // One node logs a warning in each call, and another panics in its first call, so its panic is logged too.
        let warns = warning(&mut graph, 1);
        let declaration = declare(0).audio_output(ChannelMap::MONO).build().unwrap();
        let [out] = declaration.audio_outputs().indices().unwrap();
        graph
            .add(
                NodeKey::new(2),
                Prepared::new(declaration, move |io| {
                    let (_, mut outputs) = io.audio();
                    outputs.get_mut(out).plane_mut(0).fill(1.0);
                    panic!("the node fails in its first call");
                }),
            )
            .unwrap();
        let speaker = speaker(&mut graph, 9, warns);
        graph
            .connect(tutti_graph::Wire::audio(
                Port::new(NodeKey::new(2), out),
                speaker,
            ))
            .unwrap();
        graph.commit().unwrap();
        let before = calls.load(Ordering::Relaxed);
        render(&mut renderer, BLOCK * 3, 9);
        assert_eq!(
            calls.load(Ordering::Relaxed),
            before,
            "the render called into tracing"
        );
        // The records are there, and the drain is what hands them to `tracing`.
        assert!(log.drain() > 0);
        assert!(calls.load(Ordering::Relaxed) > before);
    });
}
