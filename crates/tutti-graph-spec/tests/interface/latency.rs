//! The latency budget `MAX_LATENCY`: a stated latency past it is refused at `add`, and a wire that
//! would make an arrival past it is refused at `connect`. Nothing is clamped.

use crate::fixture::config;
use tutti_buffers::ChannelMap;
use tutti_graph_node::{Arrival, Declaration, EventCapacity};
use tutti_graph_spec::{
    AnyWire, AudioWire, EditError, EventWire, MAX_LATENCY, NodeKey, Port, Spec,
};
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
pub(crate) fn wire(spec: &Spec, from: u64, to: u64) -> AudioWire {
    let [out] = spec
        .declaration(key(from))
        .unwrap()
        .audio_outputs()
        .indices()
        .unwrap();
    let [input] = spec
        .declaration(key(to))
        .unwrap()
        .audio_inputs()
        .indices()
        .unwrap();
    AudioWire::new(Port::new(key(from), out), Port::new(key(to), input))
}

fn link(spec: &mut Spec, from: u64, to: u64) -> Result<(), EditError> {
    let wire = wire(spec, from, to);
    spec.connect(wire)
}

/// A `Spec` of the nodes `1..=latencies.len()` with those latencies and the output `100`.
fn nodes(latencies: &[usize]) -> Spec {
    let mut spec = Spec::new(config());
    for (i, &frames) in latencies.iter().enumerate() {
        spec.add(key(i as u64 + 1), pass(frames)).unwrap();
    }
    spec.add_output(key(100), ChannelMap::MONO).unwrap();
    spec
}

/// Asserts that wiring `from` to `to` is refused for `arrival` frames, names that wire and leaves
/// the `Spec` as it was.
#[track_caller]
fn refuses(spec: &mut Spec, from: u64, to: u64, frames: usize) {
    let before = spec.clone();
    let wire = wire(&before, from, to);
    assert_eq!(
        spec.connect(wire),
        Err(EditError::PathLatency {
            wire: wire.into(),
            arrival: arrival(frames)
        })
    );
    assert_eq!(*spec, before);
    assert!(!spec.contains_wire(wire));
}

#[test]
fn the_budget_is_ten_seconds_at_192_khz() {
    assert_eq!(MAX_LATENCY.samples(), Samples::new(MAX));
}

#[test]
fn a_latency_of_exactly_the_budget_is_added() {
    let mut spec = Spec::new(config());
    spec.add(key(1), pass(MAX)).unwrap();
    assert_eq!(spec.declaration(key(1)).unwrap().latency(), MAX_LATENCY);
}

#[test]
fn one_frame_past_the_budget_is_refused_naming_the_node_and_changes_nothing() {
    let mut spec = Spec::new(config());
    spec.add(key(9), pass(0)).unwrap();
    let before = spec.clone();
    let over = latency(MAX + 1);
    assert_eq!(
        spec.add(key(1), pass(MAX + 1)),
        Err(EditError::Latency {
            node: key(1),
            latency: over
        })
    );
    assert_eq!(spec, before);
    // The key is free again: the refusal did not take it.
    spec.add(key(1), pass(MAX)).unwrap();
}

#[test]
fn a_duplicate_key_is_reported_before_the_latency() {
    let mut spec = Spec::new(config());
    spec.add(key(1), pass(0)).unwrap();
    assert_eq!(
        spec.add(key(1), pass(MAX + 1)),
        Err(EditError::DuplicateKey(key(1)))
    );
}

#[test]
fn a_chain_exactly_at_the_budget_is_accepted() {
    // The arrival of the output is 1 000 000 + 920 000 = the budget.
    let mut spec = nodes(&[1_000_000, MAX - 1_000_000]);
    link(&mut spec, 1, 2).unwrap();
    link(&mut spec, 2, 100).unwrap();
    // A node's own latency is not part of its arrival: a node at the budget that feeds the output
    // arrives there at the budget.
    let mut spec = nodes(&[MAX]);
    link(&mut spec, 1, 100).unwrap();
}

#[test]
fn one_frame_over_is_refused_at_the_wire_that_crosses() {
    let mut spec = nodes(&[1_000_000, MAX - 1_000_000 + 1]);
    link(&mut spec, 1, 2).unwrap();
    refuses(&mut spec, 2, 100, MAX + 1);
}

#[test]
fn the_wire_that_crosses_is_the_last_one_made_whatever_the_order() {
    // The same three wires in the order the chain is built backwards: the first wire made is the
    // one nearest the output, so the budget is crossed by the wire into the head of the chain.
    let mut spec = nodes(&[1_000_000, MAX - 1_000_000 + 1]);
    link(&mut spec, 2, 100).unwrap();
    refuses(&mut spec, 1, 2, MAX + 1);
    // Without the crossing wire the other edits still work.
    spec.add(key(3), pass(5)).unwrap();
    link(&mut spec, 3, 2).unwrap();
}

#[test]
fn nodes_of_the_budget_cannot_be_chained_past_the_second() {
    let mut spec = nodes(&[MAX, MAX, MAX]);
    link(&mut spec, 1, 2).unwrap();
    // The arrival of node 3 would be twice the budget.
    refuses(&mut spec, 2, 3, 2 * MAX);
}

#[test]
fn a_diamond_whose_longer_branch_crosses_the_budget_refuses_that_branch() {
    // src(960 000) -> a(10) -> mix -> out, and src -> b(960 001) -> mix: through b the arrival of
    // mix is 960 000 + 960 001 = the budget + 1.
    let mut spec = nodes(&[960_000, 10, 960_001, 0]);
    link(&mut spec, 1, 2).unwrap();
    link(&mut spec, 1, 3).unwrap();
    link(&mut spec, 2, 4).unwrap();
    link(&mut spec, 4, 100).unwrap();
    refuses(&mut spec, 3, 4, MAX + 1);
    // The shorter branch and a branch exactly at the budget are accepted.
    let mut spec = nodes(&[960_000, 10, 960_000, 0]);
    link(&mut spec, 1, 2).unwrap();
    link(&mut spec, 1, 3).unwrap();
    link(&mut spec, 2, 4).unwrap();
    link(&mut spec, 4, 100).unwrap();
    link(&mut spec, 3, 4).unwrap();
}

#[test]
fn a_wire_is_refused_for_an_arrival_downstream_of_its_target() {
    // mix(5) -> out. Through b the arrival of mix is the budget less 4, so the output would arrive
    // 5 frames later: the budget + 1, which no node or wire up to mix shows.
    let mut spec = nodes(&[0, MAX - 4, 5]);
    link(&mut spec, 1, 3).unwrap();
    link(&mut spec, 3, 100).unwrap();
    refuses(&mut spec, 2, 3, MAX + 1);
}

#[test]
fn a_wire_into_an_already_long_path_from_both_ends_counts_both() {
    // Upstream of 4: 1 (1 000 000) -> 4, so 4 arrives at 1 000 000 and states 0.
    // Downstream of 5: 5 (500 000) -> 6 (420 000) -> out, which is 920 000 from 5.
    // The wire 4 -> 5 joins them: 1 000 000 + 920 000 = the budget.
    let build = |last: usize| {
        let mut spec = nodes(&[1_000_000, 0, 0, 0, 500_000, last]);
        link(&mut spec, 1, 4).unwrap();
        link(&mut spec, 5, 6).unwrap();
        link(&mut spec, 6, 100).unwrap();
        spec
    };
    let mut spec = build(420_000);
    link(&mut spec, 4, 5).unwrap();
    // One frame more in the downstream half, and the bridge is refused at 4 -> 5.
    let mut spec = build(420_001);
    refuses(&mut spec, 4, 5, MAX + 1);
}

#[test]
fn the_same_two_halves_are_refused_at_whichever_wire_closes_them() {
    // The bridge first, then the upstream half: 1 -> 4 is the wire that crosses.
    let mut spec = nodes(&[1_000_000, 0, 0, 0, 500_000, 420_001]);
    link(&mut spec, 5, 6).unwrap();
    link(&mut spec, 6, 100).unwrap();
    link(&mut spec, 4, 5).unwrap();
    refuses(&mut spec, 1, 4, MAX + 1);
    // And the downstream half last: 6 -> out.
    let mut spec = nodes(&[1_000_000, 0, 0, 0, 500_000, 420_001]);
    link(&mut spec, 1, 4).unwrap();
    link(&mut spec, 4, 5).unwrap();
    link(&mut spec, 5, 6).unwrap();
    refuses(&mut spec, 6, 100, MAX + 1);
}

#[test]
fn the_arrival_follows_the_largest_of_many_paths_through_a_wide_join() {
    // Paths of every length into one node: the longest alone decides.
    let mut spec = nodes(&[10, 20, 30, 40, MAX - 40, 0]);
    for source in 1..=4 {
        link(&mut spec, source, 6).unwrap();
    }
    link(&mut spec, 6, 100).unwrap();
    // Node 5 arrives at 6 at MAX - 40 + 0, the output at that: accepted. Chaining 4 -> 5 first
    // makes 5 arrive at 40 and the output at MAX.
    link(&mut spec, 4, 5).unwrap();
    link(&mut spec, 5, 6).unwrap();
    // One more node of 1 frame ahead of 5 crosses.
    spec.add(key(7), pass(1)).unwrap();
    refuses(&mut spec, 7, 4, MAX + 1);
}

#[test]
fn removing_a_wire_or_a_node_frees_the_budget() {
    let mut spec = nodes(&[1_000_000, 0, 920_001]);
    link(&mut spec, 1, 2).unwrap();
    link(&mut spec, 3, 100).unwrap();
    refuses(&mut spec, 2, 3, MAX + 1);
    // Removing the wire that carried the latency admits what was refused.
    assert!(spec.disconnect(wire(&spec, 1, 2)).unwrap());
    link(&mut spec, 2, 3).unwrap();
    // The path 2 -> 3 -> out is now at 0 + 920 001: node 1 is the one that cannot come back.
    refuses(&mut spec, 1, 2, MAX + 1);
    // Removing a node of the path does the same.
    spec.remove(key(3)).unwrap();
    link(&mut spec, 1, 2).unwrap();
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
    let mut spec = Spec::new(config());
    spec.add(key(1), events).unwrap();
    spec.add(key(2), sink).unwrap();
    let out = spec.add_output(key(100), ChannelMap::MONO).unwrap();
    let [sink_out] = spec
        .declaration(key(2))
        .unwrap()
        .audio_outputs()
        .indices()
        .unwrap();
    spec.connect(EventWire::new(
        Port::new(key(1), events_out),
        Port::new(key(2), events_in),
    ))
    .unwrap();
    let last = AudioWire::new(Port::new(key(2), sink_out), out);
    let before = spec.clone();
    assert_eq!(
        spec.connect(last),
        Err(EditError::PathLatency {
            wire: AnyWire::from(last),
            arrival: arrival(MAX + 1)
        })
    );
    assert_eq!(spec, before);
}

#[test]
fn a_refusal_names_the_wire_in_its_message() {
    let mut spec = nodes(&[MAX, 1]);
    link(&mut spec, 1, 2).unwrap();
    let wire = wire(&spec, 2, 100);
    let error = spec.connect(wire).unwrap_err();
    let text = error.to_string();
    assert!(text.contains(&wire.to_string()), "{text}");
    assert!(text.contains("1920001"), "{text}");
}
