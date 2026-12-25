//! A wire that leaves the plans keeps delivering what was sent over it, and its rate counts at
//! its sink, until its events have left every line and window after it.

use crate::rig::{BLOCK, PremadeNode, declaration_with_latency, graph};
use tutti_graph::Samples;
use tutti_graph::Timed;
use tutti_graph::Ump;
use tutti_graph::{AudioOutput, EventInput, EventOutput, FixedRate, RelativeRate};
use tutti_graph::{ChannelMap, Graph, NodeKey, Port, Renderer, Wire};

/// Adds under `key` a source that pushes `count` events per block, at its last frames.
fn add_source(graph: &mut Graph<f32>, key: u64, count: usize) -> Port<EventOutput> {
    let mut declaration = declaration_with_latency(0);
    let out = declaration.event_output(FixedRate::new(count as u32).unwrap());
    graph
        .add(
            NodeKey::new(key),
            PremadeNode::new(declaration, move |io| {
                let frames = io.block_frames().get();
                let mut writer = io.event_output(out);
                for i in 0..count {
                    let _ = writer.push(Timed {
                        offset: Samples::new(frames - count + i),
                        value: Ump::masked([1, 0, 0, 0]),
                    });
                }
            }),
        )
        .unwrap();
    Port::new(NodeKey::new(key), out)
}

/// Adds the relay, key 2, whose output's rate is its input's, and which forwards every event.
fn add_relay(graph: &mut Graph<f32>) -> (Port<EventInput>, Port<EventOutput>) {
    let mut declaration = declaration_with_latency(0);
    let input = declaration.event_input();
    let out = declaration.event_output(RelativeRate::new(FixedRate::ZERO).with_term(input, 1));
    graph
        .add(
            NodeKey::new(2),
            PremadeNode::new(declaration, move |io| {
                let mut events = [Timed {
                    offset: Samples::ZERO,
                    value: Ump::masked([0; 4]),
                }; BLOCK];
                let mut count = 0;
                for (slot, event) in events.iter_mut().zip(io.event_input(input).iter()) {
                    *slot = Timed {
                        offset: event.offset,
                        value: *event.value,
                    };
                    count += 1;
                }
                let mut writer = io.event_output(out);
                for event in &events[..count] {
                    let _ = writer.push(*event);
                }
            }),
        )
        .unwrap();
    (
        Port::new(NodeKey::new(2), input),
        Port::new(NodeKey::new(2), out),
    )
}

/// Adds the sink, key 3, which writes the count of events it was given in a block on every frame,
/// and the late node, key 4, of 32 frames, whose audio the sink also reads, so the relay's wire
/// into the sink is a line of 32 frames.
fn add_sink(graph: &mut Graph<f32>, from: Port<EventOutput>) {
    let mut late = declaration_with_latency(2 * BLOCK);
    let late_out = late.audio_output(ChannelMap::MONO);
    graph
        .add(
            NodeKey::new(4),
            PremadeNode::new(late, move |io| {
                let (_, mut outputs) = io.audio();
                outputs.get_mut(late_out).plane_mut(0).fill(0.0);
            }),
        )
        .unwrap();
    let mut declaration = declaration_with_latency(0);
    let audio = declaration.audio_input(ChannelMap::MONO);
    let input = declaration.event_input();
    declaration.audio_output(ChannelMap::MONO);
    let [out]: [AudioOutput; 1] = declaration.audio_outputs().indices().unwrap();
    graph
        .add(
            NodeKey::new(3),
            PremadeNode::new(declaration, move |io| {
                let count = io.event_input(input).iter().count() as f32;
                let (_, mut outputs) = io.audio();
                outputs.get_mut(out).plane_mut(0).fill(count);
            }),
        )
        .unwrap();
    graph
        .connect(Wire::audio(
            Port::new(NodeKey::new(4), late_out),
            Port::new(NodeKey::new(3), audio),
        ))
        .unwrap();
    graph
        .connect(Wire::event(from, Port::new(NodeKey::new(3), input)))
        .unwrap();
    let output = graph.add_output(NodeKey::new(9), ChannelMap::MONO).unwrap();
    graph
        .connect(Wire::audio(Port::new(NodeKey::new(3), out), output))
        .unwrap();
}

/// Renders `blocks` blocks and returns the sink's count of each.
fn counts(renderer: &mut Renderer<f32>, blocks: usize) -> Vec<f32> {
    let mut counts = Vec::new();
    for _ in 0..blocks {
        renderer.render(Samples::new(BLOCK), |_, key, planes| {
            if key == NodeKey::new(9) {
                counts.push(planes.plane(0)[0]);
            }
        });
    }
    counts
}

#[test]
fn a_lowered_rate_loses_no_event_on_a_line_across_the_swap() {
    let (mut graph, mut renderer, _log) = graph();
    let fast = add_source(&mut graph, 1, 4);
    let (input, out) = add_relay(&mut graph);
    graph.connect(Wire::event(fast, input)).unwrap();
    add_sink(&mut graph, out);
    graph.commit().unwrap();
    let mut heard = counts(&mut renderer, 4);
    // The relay keeps its state; its rate falls from 4 to 1 with its new source.
    graph.remove(NodeKey::new(1)).unwrap();
    let slow = add_source(&mut graph, 5, 1);
    graph.connect(Wire::event(slow, input)).unwrap();
    graph.commit().unwrap();
    heard.extend(counts(&mut renderer, 4));
    // Each block's events arrive two blocks later: four a block from the first source, then one.
    assert_eq!(heard, [0.0, 0.0, 4.0, 4.0, 4.0, 4.0, 1.0, 1.0]);
    assert_eq!(graph.metrics().lost_line_events(), 0);
    assert_eq!(
        graph
            .node_metrics(NodeKey::new(2))
            .unwrap()
            .refused_events(),
        0
    );
}

#[test]
fn a_draining_wire_ends_once_its_events_have_left_the_graph_and_the_next_commit_sizes_down() {
    let (mut graph, mut renderer, _log) = graph();
    let fast = add_source(&mut graph, 1, 4);
    let (input, out) = add_relay(&mut graph);
    graph.connect(Wire::event(fast, input)).unwrap();
    add_sink(&mut graph, out);
    graph.commit().unwrap();
    counts(&mut renderer, 4);
    graph.remove(NodeKey::new(1)).unwrap();
    let slow = add_source(&mut graph, 5, 1);
    let wire = Wire::event(slow, input);
    graph.connect(wire).unwrap();
    graph.commit().unwrap();
    counts(&mut renderer, 1);
    // The graph sees the adoption at `s`, one block in. The wire from node 1 had no line and the
    // relay no latency, but the relay's events stay 32 frames on its line to the sink and in a
    // window of the largest block: the wire ends at s + 32 + 16, three blocks on.
    graph.reclaim();
    let draining = graph.memory().allocated();
    // An edit that leaves the graph as it was, so the commit sends a plan of the same size.
    let commit_the_same = |graph: &mut Graph<f32>| {
        assert!(graph.disconnect(wire).unwrap());
        graph.connect(wire).unwrap();
        graph.commit().unwrap();
    };
    counts(&mut renderer, 2);
    commit_the_same(&mut graph);
    counts(&mut renderer, 1);
    graph.reclaim();
    assert_eq!(graph.memory().allocated(), draining);
    commit_the_same(&mut graph);
    counts(&mut renderer, 1);
    graph.reclaim();
    assert!(graph.memory().allocated() < draining);
}

#[test]
fn a_commit_while_the_old_events_are_on_the_line_keeps_their_wire() {
    let (mut graph, mut renderer, _log) = graph();
    let fast = add_source(&mut graph, 1, 4);
    let (input, out) = add_relay(&mut graph);
    graph.connect(Wire::event(fast, input)).unwrap();
    add_sink(&mut graph, out);
    graph.commit().unwrap();
    let mut heard = counts(&mut renderer, 4);
    graph.remove(NodeKey::new(1)).unwrap();
    let slow = add_source(&mut graph, 5, 1);
    graph.connect(Wire::event(slow, input)).unwrap();
    graph.commit().unwrap();
    heard.extend(counts(&mut renderer, 1));
    // An edit of something else, committed while four events a block are still on the line.
    graph
        .add_output(NodeKey::new(10), ChannelMap::MONO)
        .unwrap();
    graph.commit().unwrap();
    heard.extend(counts(&mut renderer, 3));
    assert_eq!(heard, [0.0, 0.0, 4.0, 4.0, 4.0, 4.0, 1.0, 1.0]);
    assert_eq!(graph.metrics().lost_line_events(), 0);
}
