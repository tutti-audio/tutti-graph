//! The memory: what a commit takes, what `collect` gives back, and the limit.

use crate::rig::{BLOCK, constant, graph, render, speaker};
use tutti_graph::GraphParts;
use tutti_graph::{AllocError, BuildError, ChannelMap, CommitError, Graph, NodeKey, Wire};

#[test]
fn collect_frees_what_the_renderer_let_go_of_and_nothing_before_it_is_let_go() {
    // What the graph that stays takes on its own.
    let (mut alone, mut alone_renderer, _log) = graph();
    let source = constant(&mut alone, 1, 0, 0.5);
    speaker(&mut alone, 9, source);
    alone.commit().unwrap();
    render(&mut alone_renderer, BLOCK, 9);
    alone.collect();
    let kept = alone.memory().allocated();

    let (mut graph, mut renderer, _log) = graph();
    let source = constant(&mut graph, 1, 0, 0.5);
    let output = speaker(&mut graph, 9, source);
    // A second source, which gives the first a delay line, and which the next commit removes.
    let late = constant(&mut graph, 2, 40, 0.25);
    graph.connect(Wire::audio(late, output)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer, BLOCK, 9);
    let both = graph.memory().allocated();
    graph.remove(NodeKey::new(2)).unwrap();
    graph.commit().unwrap();
    // The replaced instance is the renderer's until it adopts the new one.
    graph.collect();
    assert!(graph.memory().allocated() > both);
    render(&mut renderer, BLOCK, 9);
    graph.collect();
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
        .max_block(crate::rig::BLOCK)
        .build()
        .unwrap();
    let output = graph.add_output(NodeKey::new(9), ChannelMap::MONO).unwrap();
    let source = constant(&mut graph, 1, 0, 0.5);
    graph.connect(Wire::audio(source, output)).unwrap();
    let ticket = graph.commit().unwrap();
    render(&mut renderer, BLOCK, 9);
    // A latency of a second makes the source's line 48 000 frames: 192 000 bytes of f32.
    let late = constant(&mut graph, 2, 48_000, 0.25);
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
    assert!(graph.is_adopted(ticket));
    // The edit waits: removing the late source commits.
    graph.remove(NodeKey::new(2)).unwrap();
    assert!(graph.commit().is_ok());
}

#[test]
fn collect_never_shrinks_the_memory_below_its_capacity_and_reserve_adds_room() {
    let capacity = 1 << 20;
    let GraphParts {
        mut graph,
        mut renderer,
        log: _log,
        ..
    } = Graph::<f32>::builder()
        .workers(0)
        .memory_capacity(capacity)
        .max_block(crate::rig::BLOCK)
        .build()
        .unwrap();
    // Nothing is allocated, and `collect` keeps the capacity all the same.
    graph.collect();
    assert!(graph.memory().capacity() >= capacity);
    let source = constant(&mut graph, 1, 0, 0.5);
    let output = speaker(&mut graph, 9, source);
    // A line of ten seconds, 1 920 000 bytes of f32, more than the capacity, then its removal.
    let late = constant(&mut graph, 2, 480_000, 0.25);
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
    graph.collect();
    let kept = graph.memory().capacity();
    assert!(kept >= capacity && kept < 2 * capacity, "{kept}");
    graph.reserve(4 * capacity).unwrap();
    assert!(graph.memory().capacity() >= kept + 4 * capacity);
}
