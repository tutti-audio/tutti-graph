//! The memory: what a commit takes, what `reclaim` gives back, and the limit.

use crate::rig::{
    BLOCK, PremadeNode, add_constant, add_speaker, declaration_with_latency, graph, render,
};
use tutti_graph::GraphParts;
use tutti_graph::port::{AudioSink, AudioSource};
use tutti_graph::{
    AllocError, AudioInput, AudioOutput, BuildError, ChannelMap, CommitError, Graph, NodeKey, Port,
    Wire,
};

/// Adds under `key` a mono node of `latency` frames that writes silence, and returns its input and its output.
fn add_relay(
    graph: &mut Graph<f32>,
    key: u64,
    latency: usize,
) -> (Port<AudioInput>, Port<AudioOutput>) {
    let mut declaration = declaration_with_latency(latency);
    let input = declaration.audio_input(ChannelMap::MONO);
    let out = declaration.audio_output(ChannelMap::MONO);
    let key = NodeKey::new(key);
    graph
        .add(
            key,
            PremadeNode::new(declaration, move |io| {
                let (_, mut outputs) = io.audio();
                outputs.get_mut(out).plane_mut(0).fill(0.0);
            }),
        )
        .unwrap();
    (Port::new(key, input), Port::new(key, out))
}

/// The wire between two ports.
fn audio(from: Port<impl Into<AudioSource>>, to: Port<impl Into<AudioSink>>) -> Wire {
    Wire::audio(from, to)
}

#[test]
fn reclaim_frees_what_the_renderer_let_go_of_and_nothing_before_it_is_let_go() {
    // What the graph that stays takes on its own.
    let (mut alone, mut alone_renderer, _log) = graph();
    let source = add_constant(&mut alone, 1, 0, 0.5);
    add_speaker(&mut alone, 9, source);
    alone.commit().unwrap();
    render(&mut alone_renderer, BLOCK, 9);
    alone.reclaim();
    let kept = alone.memory().allocated();

    let (mut graph, mut renderer, _log) = graph();
    let source = add_constant(&mut graph, 1, 0, 0.5);
    let output = add_speaker(&mut graph, 9, source);
    // A second source, which gives the first a delay line, and which the next commit removes.
    let late = add_constant(&mut graph, 2, 40, 0.25);
    graph.connect(Wire::audio(late, output)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer, BLOCK, 9);
    let both = graph.memory().allocated();
    graph.remove(NodeKey::new(2)).unwrap();
    graph.commit().unwrap();
    // The replaced instance is the renderer's until it adopts the new one.
    graph.reclaim();
    assert!(graph.memory().allocated() > both);
    render(&mut renderer, BLOCK, 9);
    graph.reclaim();
    assert_eq!(graph.memory().allocated(), kept);
    assert_eq!(graph.memory().capacity(), alone.memory().capacity());
}

#[test]
fn a_commit_the_memory_limit_cannot_place_is_refused_by_name_and_the_running_plan_stays() {
    let GraphParts {
        mut graph,
        mut renderer,
        log: _log,
        ..
    } = Graph::<f32>::builder()
        .workers(0)
        .memory_limit(64 * 1024)
        .max_block(crate::rig::max_block(crate::rig::BLOCK))
        .build()
        .unwrap();
    let output = graph.add_output(NodeKey::new(9), ChannelMap::MONO).unwrap();
    let source = add_constant(&mut graph, 1, 0, 0.5);
    graph.connect(Wire::audio(source, output)).unwrap();
    let ticket = graph.commit().unwrap();
    render(&mut renderer, BLOCK, 9);
    // A latency of a second makes the source's line 48 000 frames: 192 000 bytes of f32.
    let late = add_constant(&mut graph, 2, 48_000, 0.25);
    graph.connect(Wire::audio(late, output)).unwrap();
    let refused = graph.commit();
    assert!(
        matches!(
            refused,
            Err(CommitError::Build(BuildError::Alloc(
                AllocError::NoRoom { .. }
            )))
        ),
        "{refused:?}"
    );
    assert!(graph.memory().capacity() <= 64 * 1024);
    assert_eq!(render(&mut renderer, BLOCK, 9), [0.5; BLOCK]);
    assert!(graph.is_running(ticket));
    // The edit waits: removing the late source commits.
    graph.remove(NodeKey::new(2)).unwrap();
    assert!(graph.commit().is_ok());
}

#[test]
fn reclaim_never_shrinks_the_memory_below_its_capacity_and_reserve_adds_room() {
    let capacity = 1 << 20;
    let GraphParts {
        mut graph,
        mut renderer,
        log: _log,
        ..
    } = Graph::<f32>::builder()
        .workers(0)
        .memory_capacity(capacity)
        .max_block(crate::rig::max_block(crate::rig::BLOCK))
        .build()
        .unwrap();
    // Nothing is allocated, and `reclaim` keeps the capacity all the same.
    graph.reclaim();
    assert!(graph.memory().capacity() >= capacity);
    let source = add_constant(&mut graph, 1, 0, 0.5);
    let output = add_speaker(&mut graph, 9, source);
    // A line of ten seconds, 1 920 000 bytes of f32, more than the capacity, then its removal.
    let late = add_constant(&mut graph, 2, 480_000, 0.25);
    graph.connect(Wire::audio(late, output)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer, BLOCK, 9);
    assert!(graph.memory().capacity() > capacity);
    // Every node and output removed: what stays allocated is the empty graph's few bytes.
    for key in [1, 2, 9] {
        graph.remove(NodeKey::new(key)).unwrap();
    }
    graph.commit().unwrap();
    render(&mut renderer, BLOCK, 9);
    graph.reclaim();
    let kept = graph.memory().capacity();
    assert!(kept >= capacity && kept < 2 * capacity, "{kept}");
    graph.reserve(4 * capacity).unwrap();
    assert!(graph.memory().capacity() >= kept + 4 * capacity);
}

#[test]
fn latencies_that_sum_past_any_memory_are_refused_by_name_and_the_running_plan_stays() {
    let largest = u32::MAX as usize;
    let GraphParts {
        mut graph,
        mut renderer,
        log: _log,
        ..
    } = Graph::<f32>::builder()
        .workers(0)
        .memory_limit(64 * 1024)
        .max_block(crate::rig::max_block(crate::rig::BLOCK))
        .build()
        .unwrap();
    let output = graph.add_output(NodeKey::new(9), ChannelMap::MONO).unwrap();
    let near = add_constant(&mut graph, 3, 0, 0.5);
    graph.connect(Wire::audio(near, output)).unwrap();
    let ticket = graph.commit().unwrap();
    assert_eq!(render(&mut renderer, BLOCK, 9), [0.5; BLOCK]);
    assert!(graph.is_running(ticket));
    // Two chained nodes of the largest latency: the wire of the near source waits twice that, past any memory.
    let far = add_constant(&mut graph, 1, largest, 0.25);
    let (into_relay, from_relay) = add_relay(&mut graph, 2, largest);
    graph.connect(audio(far, into_relay)).unwrap();
    graph.connect(audio(from_relay, output)).unwrap();
    let refused = graph.commit();
    assert!(
        matches!(
            refused,
            Err(CommitError::Build(BuildError::Alloc(
                AllocError::NoRoom { .. }
            )))
        ),
        "{refused:?}"
    );
    assert!(graph.memory().capacity() <= 64 * 1024);
    assert_eq!(render(&mut renderer, BLOCK, 9), [0.5; BLOCK]);
    // The edit waits: removing both far nodes commits.
    graph.remove(NodeKey::new(1)).unwrap();
    graph.remove(NodeKey::new(2)).unwrap();
    assert!(graph.commit().is_ok());
}

#[test]
fn removing_a_wire_that_raises_a_wait_past_the_limit_is_refused_at_the_commit_and_the_wire_back_commits()
 {
    const LIMIT: usize = 2 * 1024;
    let GraphParts {
        mut graph,
        mut renderer,
        log: _log,
        ..
    } = Graph::<f32>::builder()
        .workers(0)
        .memory_limit(LIMIT)
        .max_block(crate::rig::max_block(crate::rig::BLOCK))
        .build()
        .unwrap();
    let output = graph.add_output(NodeKey::new(9), ChannelMap::MONO).unwrap();
    // A source of 500 frames feeds a relay, which meets a source of 600 frames at the output:
    // the relay's wire waits 100 frames.
    let slow = add_constant(&mut graph, 1, 500, 0.25);
    let (into_relay, from_relay) = add_relay(&mut graph, 2, 0);
    let late = add_constant(&mut graph, 3, 600, 0.5);
    let feed = audio(slow, into_relay);
    graph.connect(feed).unwrap();
    graph.connect(audio(from_relay, output)).unwrap();
    graph.connect(audio(late, output)).unwrap();
    let ticket = graph.commit().unwrap();
    render(&mut renderer, BLOCK, 9);
    assert!(graph.is_running(ticket));
    // Removing the wire into the relay makes the relay's wire wait 600 frames: more than the limit holds.
    assert!(graph.disconnect(feed).unwrap());
    let refused = graph.commit();
    assert!(
        matches!(
            refused,
            Err(CommitError::Build(BuildError::Alloc(
                AllocError::NoRoom { .. }
            )))
        ),
        "{refused:?}"
    );
    assert!(graph.memory().capacity() <= LIMIT);
    render(&mut renderer, BLOCK, 9);
    assert!(graph.is_running(ticket));
    // The wire back brings the graph under the limit again.
    graph.connect(feed).unwrap();
    assert!(graph.commit().is_ok());
}
