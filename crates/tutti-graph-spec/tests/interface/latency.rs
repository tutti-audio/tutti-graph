//! The latency budget `MAX_LATENCY`: a stated latency past it is refused at `add_node`, and a wire that
//! would make an arrival past it is refused at `connect`. Nothing is clamped.

use tutti_buffers::ChannelMap;
use tutti_graph_node::{Arrival, Declaration, EventCapacity};
use tutti_graph_spec::{EditError, Graph, MAX_LATENCY, NodeKey, Port, Wire};
use tutti_units::{Latency, Samples};

pub(crate) const MAX: usize = 1_920_000;

pub(crate) fn key(n: u64) -> NodeKey {
    NodeKey::new(n)
}

fn latency(frames: usize) -> Latency {
    Latency::new(Samples::new(frames))
}

fn arrival(frames: usize) -> Arrival {
    Arrival::new(Samples::new(frames))
}

/// A node with one mono input and one mono output that states `frames` of latency.
pub(crate) fn pass(frames: usize) -> Declaration {
    Declaration::new(latency(frames))
        .audio_input(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap()
}

/// The wire from the one output port of `from` to the one input port of `to`.
pub(crate) fn wire(graph: &Graph, from: u64, to: u64) -> Wire {
    let [out] = graph
        .declaration(key(from))
        .unwrap()
        .audio_outputs()
        .indices()
        .unwrap();
    let [input] = graph
        .declaration(key(to))
        .unwrap()
        .audio_inputs()
        .indices()
        .unwrap();
    Wire::Audio {
        from: Port::new(key(from), out),
        to: Port::new(key(to), input),
    }
}

fn link(graph: &mut Graph, from: u64, to: u64) -> Result<(), EditError> {
    let wire = wire(graph, from, to);
    graph.connect(wire)
}

/// A `Graph` of the nodes `1..=latencies.len()` with those latencies and the output `100`.
fn nodes(latencies: &[usize]) -> Graph {
    let mut graph = Graph::new();
    for (i, &frames) in latencies.iter().enumerate() {
        graph.add_node(key(i as u64 + 1), pass(frames)).unwrap();
    }
    graph.add_output(key(100), ChannelMap::MONO).unwrap();
    graph
}

/// Asserts that wiring `from` to `to` is refused for `arrival` frames, names that wire and leaves
/// the `Graph` as it was.
#[track_caller]
fn refuses(graph: &mut Graph, from: u64, to: u64, frames: usize) {
    let before = graph.clone();
    let wire = wire(&before, from, to);
    assert_eq!(
        graph.connect(wire),
        Err(EditError::PathLatency {
            wire,
            arrival: arrival(frames)
        })
    );
    assert_eq!(*graph, before);
    assert!(!graph.contains_wire(wire));
}

#[test]
fn the_budget_is_ten_seconds_at_192_khz() {
    assert_eq!(MAX_LATENCY.samples(), Samples::new(MAX));
}

#[test]
fn a_latency_of_exactly_the_budget_is_added() {
    let mut graph = Graph::new();
    graph.add_node(key(1), pass(MAX)).unwrap();
    assert_eq!(graph.declaration(key(1)).unwrap().latency(), MAX_LATENCY);
}

#[test]
fn one_frame_past_the_budget_is_refused_naming_the_node_and_changes_nothing() {
    let mut graph = Graph::new();
    graph.add_node(key(9), pass(0)).unwrap();
    let before = graph.clone();
    let over = latency(MAX + 1);
    assert_eq!(
        graph.add_node(key(1), pass(MAX + 1)),
        Err(EditError::NodeLatency {
            node: key(1),
            latency: over
        })
    );
    assert_eq!(graph, before);
    // The key is free again: the refusal did not take it.
    graph.add_node(key(1), pass(MAX)).unwrap();
}

#[test]
fn a_duplicate_node_is_reported_before_the_latency() {
    let mut graph = Graph::new();
    graph.add_node(key(1), pass(0)).unwrap();
    assert_eq!(
        graph.add_node(key(1), pass(MAX + 1)),
        Err(EditError::DuplicateNode(key(1)))
    );
}

#[test]
fn a_chain_exactly_at_the_budget_is_accepted() {
    // The arrival of the output is 1 000 000 + 920 000 = the budget.
    let mut graph = nodes(&[1_000_000, MAX - 1_000_000]);
    link(&mut graph, 1, 2).unwrap();
    link(&mut graph, 2, 100).unwrap();
    // A node's own latency is not part of its arrival: a node at the budget that feeds the output
    // arrives there at the budget.
    let mut graph = nodes(&[MAX]);
    link(&mut graph, 1, 100).unwrap();
}

#[test]
fn one_frame_over_is_refused_at_the_wire_that_crosses() {
    let mut graph = nodes(&[1_000_000, MAX - 1_000_000 + 1]);
    link(&mut graph, 1, 2).unwrap();
    refuses(&mut graph, 2, 100, MAX + 1);
}

#[test]
fn the_wire_that_crosses_is_the_last_one_made_whatever_the_order() {
    // The same three wires in the order the chain is built backwards: the first wire made is the
    // one nearest the output, so the budget is crossed by the wire into the head of the chain.
    let mut graph = nodes(&[1_000_000, MAX - 1_000_000 + 1]);
    link(&mut graph, 2, 100).unwrap();
    refuses(&mut graph, 1, 2, MAX + 1);
    // Without the crossing wire the other edits still work.
    graph.add_node(key(3), pass(5)).unwrap();
    link(&mut graph, 3, 2).unwrap();
}

#[test]
fn nodes_of_the_budget_cannot_be_chained_past_the_second() {
    let mut graph = nodes(&[MAX, MAX, MAX]);
    link(&mut graph, 1, 2).unwrap();
    // The arrival of node 3 would be twice the budget.
    refuses(&mut graph, 2, 3, 2 * MAX);
}

#[test]
fn a_diamond_whose_longer_branch_crosses_the_budget_refuses_that_branch() {
    // src(960 000) -> a(10) -> mix -> out, and src -> b(960 001) -> mix: through b the arrival of
    // mix is 960 000 + 960 001 = the budget + 1.
    let mut graph = nodes(&[960_000, 10, 960_001, 0]);
    link(&mut graph, 1, 2).unwrap();
    link(&mut graph, 1, 3).unwrap();
    link(&mut graph, 2, 4).unwrap();
    link(&mut graph, 4, 100).unwrap();
    refuses(&mut graph, 3, 4, MAX + 1);
    // The shorter branch and a branch exactly at the budget are accepted.
    let mut graph = nodes(&[960_000, 10, 960_000, 0]);
    link(&mut graph, 1, 2).unwrap();
    link(&mut graph, 1, 3).unwrap();
    link(&mut graph, 2, 4).unwrap();
    link(&mut graph, 4, 100).unwrap();
    link(&mut graph, 3, 4).unwrap();
}

#[test]
fn a_wire_is_refused_for_an_arrival_downstream_of_its_target() {
    // mix(5) -> out. Through b the arrival of mix is the budget less 4, so the output would arrive
    // 5 frames later: the budget + 1, which no node or wire up to mix shows.
    let mut graph = nodes(&[0, MAX - 4, 5]);
    link(&mut graph, 1, 3).unwrap();
    link(&mut graph, 3, 100).unwrap();
    refuses(&mut graph, 2, 3, MAX + 1);
}

#[test]
fn a_wire_into_an_already_long_path_from_both_ends_counts_both() {
    // Upstream of 4: 1 (1 000 000) -> 4, so 4 arrives at 1 000 000 and states 0.
    // Downstream of 5: 5 (500 000) -> 6 (420 000) -> out, which is 920 000 from 5.
    // The wire 4 -> 5 joins them: 1 000 000 + 920 000 = the budget.
    let build = |last: usize| {
        let mut graph = nodes(&[1_000_000, 0, 0, 0, 500_000, last]);
        link(&mut graph, 1, 4).unwrap();
        link(&mut graph, 5, 6).unwrap();
        link(&mut graph, 6, 100).unwrap();
        graph
    };
    let mut graph = build(420_000);
    link(&mut graph, 4, 5).unwrap();
    // One frame more in the downstream half, and the bridge is refused at 4 -> 5.
    let mut graph = build(420_001);
    refuses(&mut graph, 4, 5, MAX + 1);
}

#[test]
fn the_same_two_halves_are_refused_at_whichever_wire_closes_them() {
    // The bridge first, then the upstream half: 1 -> 4 is the wire that crosses.
    let mut graph = nodes(&[1_000_000, 0, 0, 0, 500_000, 420_001]);
    link(&mut graph, 5, 6).unwrap();
    link(&mut graph, 6, 100).unwrap();
    link(&mut graph, 4, 5).unwrap();
    refuses(&mut graph, 1, 4, MAX + 1);
    // And the downstream half last: 6 -> out.
    let mut graph = nodes(&[1_000_000, 0, 0, 0, 500_000, 420_001]);
    link(&mut graph, 1, 4).unwrap();
    link(&mut graph, 4, 5).unwrap();
    link(&mut graph, 5, 6).unwrap();
    refuses(&mut graph, 6, 100, MAX + 1);
}

#[test]
fn the_arrival_follows_the_largest_of_many_paths_through_a_wide_sum() {
    // Paths of every length into one node: the longest alone decides.
    let mut graph = nodes(&[10, 20, 30, 40, MAX - 40, 0]);
    for source in 1..=4 {
        link(&mut graph, source, 6).unwrap();
    }
    link(&mut graph, 6, 100).unwrap();
    // Node 5 arrives at 6 at MAX - 40 + 0, the output at that: accepted. Chaining 4 -> 5 first
    // makes 5 arrive at 40 and the output at MAX.
    link(&mut graph, 4, 5).unwrap();
    link(&mut graph, 5, 6).unwrap();
    // One more node of 1 frame ahead of 5 crosses.
    graph.add_node(key(7), pass(1)).unwrap();
    refuses(&mut graph, 7, 4, MAX + 1);
}

#[test]
fn removing_a_wire_or_a_node_frees_the_budget() {
    let mut graph = nodes(&[1_000_000, 0, 920_001]);
    link(&mut graph, 1, 2).unwrap();
    link(&mut graph, 3, 100).unwrap();
    refuses(&mut graph, 2, 3, MAX + 1);
    // Removing the wire that carried the latency admits what was refused.
    assert!(graph.disconnect(wire(&graph, 1, 2)).unwrap());
    link(&mut graph, 2, 3).unwrap();
    // The path 2 -> 3 -> out is now at 0 + 920 001: node 1 is the one that cannot come back.
    refuses(&mut graph, 1, 2, MAX + 1);
    // Removing a node of the path does the same.
    graph.remove(key(3)).unwrap();
    link(&mut graph, 1, 2).unwrap();
}

#[test]
fn an_event_wire_counts_in_the_arrival() {
    let events = Declaration::new(latency(MAX))
        .event_output(EventCapacity::new(4).unwrap())
        .build()
        .unwrap();
    let sink = Declaration::new(latency(1))
        .event_input()
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [events_out] = events.event_outputs().indices().unwrap();
    let [events_in] = sink.event_inputs().indices().unwrap();
    let mut graph = Graph::new();
    graph.add_node(key(1), events).unwrap();
    graph.add_node(key(2), sink).unwrap();
    let out = graph.add_output(key(100), ChannelMap::MONO).unwrap();
    let [sink_out] = graph
        .declaration(key(2))
        .unwrap()
        .audio_outputs()
        .indices()
        .unwrap();
    graph
        .connect(Wire::Event {
            from: Port::new(key(1), events_out),
            to: Port::new(key(2), events_in),
        })
        .unwrap();
    let last = Wire::Audio {
        from: Port::new(key(2), sink_out),
        to: out,
    };
    let before = graph.clone();
    assert_eq!(
        graph.connect(last),
        Err(EditError::PathLatency {
            wire: last,
            arrival: arrival(MAX + 1)
        })
    );
    assert_eq!(graph, before);
}

#[test]
fn a_refusal_names_the_wire_in_its_message() {
    let mut graph = nodes(&[MAX, 1]);
    link(&mut graph, 1, 2).unwrap();
    let wire = wire(&graph, 2, 100);
    let error = graph.connect(wire).unwrap_err();
    let text = error.to_string();
    assert!(text.contains(&wire.to_string()), "{text}");
    assert!(text.contains("1920001"), "{text}");
}

#[test]
fn arrivals_name_every_node_and_output_with_the_largest_latency_into_it() {
    // 1 (10 frames) and 2 (5 frames) feed 3, which feeds the output 100; 4 has no wire.
    let mut graph = nodes(&[10, 5, 7, 3]);
    link(&mut graph, 1, 3).unwrap();
    link(&mut graph, 2, 3).unwrap();
    link(&mut graph, 3, 100).unwrap();
    let frames: Vec<(u64, usize)> = graph
        .arrivals()
        .into_iter()
        .map(|(k, a)| (k.get(), a.get().get()))
        .collect();
    assert_eq!(frames, [(1, 0), (2, 0), (3, 10), (4, 0), (100, 17)],);
}
