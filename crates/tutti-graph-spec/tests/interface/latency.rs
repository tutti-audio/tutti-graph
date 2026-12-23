//! The arrival of a node is the largest sum of the latencies along a path into it. A `Latency` is at most `2^32 - 1` frames
//! and the sums are made in `u64` in one place, so no sum overflows or saturates. The graph checks no limit on a path.

use crate::fixture::LONG;
use tutti_buffers::ChannelMap;
use tutti_graph_node::{Declaration, FixedRate};
use tutti_graph_spec::{EditError, NodeKey, Port, Topology, Wire};
use tutti_units::{Latency, Samples};

pub(crate) fn key(n: u64) -> NodeKey {
    NodeKey::new(n)
}

fn latency(frames: usize) -> Latency {
    Latency::new(Samples::new(frames)).unwrap()
}

/// A node with one mono input and one mono output that states `frames` of latency.
pub(crate) fn pass_through(frames: usize) -> Declaration {
    let mut declaration = Declaration::new();
    declaration.set_latency(latency(frames));
    declaration.audio_input(ChannelMap::MONO);
    declaration.audio_output(ChannelMap::MONO);
    declaration
}

/// The wire from the one output port of `from` to the one input port of `to`.
pub(crate) fn wire(topology: &Topology, from: u64, to: u64) -> Wire {
    let [out] = topology
        .declaration(key(from))
        .unwrap()
        .audio_outputs()
        .indices()
        .unwrap();
    let [input] = topology
        .declaration(key(to))
        .unwrap()
        .audio_inputs()
        .indices()
        .unwrap();
    Wire::audio(Port::new(key(from), out), Port::new(key(to), input))
}

fn link(topology: &mut Topology, from: u64, to: u64) -> Result<(), EditError> {
    let wire = wire(topology, from, to);
    topology.connect(wire)
}

/// A `Topology` of the nodes `1..=latencies.len()` with those latencies and the output `100`.
fn nodes(latencies: &[usize]) -> Topology {
    let mut topology = Topology::new();
    for (i, &frames) in latencies.iter().enumerate() {
        topology
            .add_node(key(i as u64 + 1), pass_through(frames))
            .unwrap();
    }
    topology.add_output(key(100), ChannelMap::MONO).unwrap();
    topology
}

/// The arrivals of every node and output of `graph`, in key order.
fn arrivals(topology: &Topology) -> Vec<(u64, usize)> {
    topology
        .timing()
        .arrivals()
        .map(|(k, a)| (k.get(), a.get().get()))
        .collect()
}

#[test]
fn the_arrival_follows_the_largest_of_many_paths_through_a_wide_sum() {
    // Paths of every length into one node: the longest alone decides.
    let mut topology = nodes(&[10, 20, 30, 40, LONG - 40, 0]);
    for source in 1..=4 {
        link(&mut topology, source, 6).unwrap();
    }
    link(&mut topology, 6, 100).unwrap();
    // Node 5 has no wire in: the longest path into 6 is the one through 4, at 40.
    link(&mut topology, 4, 5).unwrap();
    link(&mut topology, 5, 6).unwrap();
    // Chaining 4 into 5 makes 5 arrive at 40, so 6 arrives at 40 + (LONG - 40).
    assert_eq!(
        arrivals(&topology),
        [
            (1, 0),
            (2, 0),
            (3, 0),
            (4, 0),
            (5, 40),
            (6, LONG),
            (100, LONG)
        ]
    );
}

#[test]
fn a_path_longer_than_ten_seconds_at_192_khz_is_added_and_arrives_when_it_says() {
    // Nothing refuses a latency or a path by its length: this is the old budget, twice over.
    let mut topology = nodes(&[LONG, LONG]);
    link(&mut topology, 1, 2).unwrap();
    link(&mut topology, 2, 100).unwrap();
    assert_eq!(arrivals(&topology), [(1, 0), (2, LONG), (100, 2 * LONG)]);
}

#[test]
fn removing_a_wire_or_a_node_shortens_the_arrivals() {
    let mut topology = nodes(&[1_000_000, 0, 920_001]);
    link(&mut topology, 1, 2).unwrap();
    link(&mut topology, 2, 3).unwrap();
    link(&mut topology, 3, 100).unwrap();
    assert_eq!(
        arrivals(&topology),
        [(1, 0), (2, 1_000_000), (3, 1_000_000), (100, 1_920_001)]
    );
    assert!(topology.disconnect(wire(&topology, 1, 2)).unwrap());
    assert_eq!(arrivals(&topology)[1], (2, 0));
    assert_eq!(arrivals(&topology)[3], (100, 920_001));
}

#[test]
fn an_event_wire_counts_in_the_arrival() {
    let mut events = Declaration::new();
    events.set_latency(latency(LONG));
    events.event_output(FixedRate::new(4).unwrap());
    let mut declaration = Declaration::new();
    declaration.set_latency(latency(1));
    declaration.event_input();
    declaration.audio_output(ChannelMap::MONO);
    let [events_out] = events.event_outputs().indices().unwrap();
    let [events_in] = declaration.event_inputs().indices().unwrap();
    let mut topology = Topology::new();
    topology.add_node(key(1), events).unwrap();
    topology.add_node(key(2), declaration).unwrap();
    let out = topology.add_output(key(100), ChannelMap::MONO).unwrap();
    let [sink_out] = topology
        .declaration(key(2))
        .unwrap()
        .audio_outputs()
        .indices()
        .unwrap();
    topology
        .connect(Wire::event(
            Port::new(key(1), events_out),
            Port::new(key(2), events_in),
        ))
        .unwrap();
    topology
        .connect(Wire::audio(Port::new(key(2), sink_out), out))
        .unwrap();
    assert_eq!(arrivals(&topology), [(1, 0), (2, LONG), (100, LONG + 1)]);
}

/// A latency cannot be declared past `Latency::MAX`, so a path sums to at most `(nodes - 1) * Latency::MAX` frames: three nodes of the
/// largest latency, chained, arrive at exactly two and three times it, with no saturation, in the timing, its slack and its
/// alignment.
#[cfg(target_pointer_width = "64")]
#[test]
fn the_largest_latencies_chained_sum_exactly() {
    let largest = u32::MAX as usize;
    assert_eq!(Latency::new(Samples::new(largest + 1)), None);
    assert_eq!(Latency::new(Samples::new(largest)), Some(Latency::MAX));
    let mut topology = nodes(&[largest, largest, largest]);
    link(&mut topology, 1, 2).unwrap();
    link(&mut topology, 2, 3).unwrap();
    link(&mut topology, 3, 100).unwrap();
    assert_eq!(
        arrivals(&topology),
        [(1, 0), (2, largest), (3, 2 * largest), (100, 3 * largest)]
    );
    let timing = topology.timing();
    assert_eq!(timing.alignment().get(), Samples::new(3 * largest));
    let slack = timing.slack(tutti_graph_spec::Site::Wire(wire(&topology, 2, 3)));
    assert_eq!(slack, Some(Samples::ZERO));
}

#[test]
fn arrivals_name_every_node_and_output_with_the_largest_latency_into_it() {
    // 1 (10 frames) and 2 (5 frames) feed 3, which feeds the output 100; 4 has no wire.
    let mut topology = nodes(&[10, 5, 7, 3]);
    link(&mut topology, 1, 3).unwrap();
    link(&mut topology, 2, 3).unwrap();
    link(&mut topology, 3, 100).unwrap();
    assert_eq!(
        arrivals(&topology),
        [(1, 0), (2, 0), (3, 10), (4, 0), (100, 17)]
    );
}

#[test]
fn the_order_runs_every_wire_forward_and_takes_the_smallest_ready_key_first() {
    // 5 and 4 feed 2, which feeds the output 100; 1 and 3 have no wire.
    let mut topology = nodes(&[0, 0, 0, 0, 0]);
    link(&mut topology, 5, 2).unwrap();
    link(&mut topology, 4, 2).unwrap();
    link(&mut topology, 2, 100).unwrap();
    let order: Vec<u64> = topology
        .topological_order()
        .iter()
        .copied()
        .map(NodeKey::get)
        .collect();
    assert_eq!(order, [1, 3, 4, 5, 2, 100]);
}

#[test]
fn an_output_that_arrives_early_waits_for_the_alignment() {
    // 1 (10 frames) feeds the output 100 and 2 (3 frames) the output 101: the outputs line up at 10.
    let mut topology = nodes(&[10, 3]);
    topology.add_output(key(101), ChannelMap::MONO).unwrap();
    link(&mut topology, 1, 100).unwrap();
    link(&mut topology, 2, 101).unwrap();
    let timing = topology.timing();
    assert_eq!(timing.alignment().get(), Samples::new(10));
    let slack = |output| timing.slack(tutti_graph_spec::Site::Output(key(output)));
    assert_eq!(slack(100), Some(Samples::ZERO));
    assert_eq!(slack(101), Some(Samples::new(7)));
    assert_eq!(slack(102), None);
}

#[test]
fn removing_a_wire_can_raise_the_slack_of_another_wire() {
    // 1 (500 frames) feeds 2, which feeds the output 100 beside 3 (600 frames): the wire 2 to 100 waits 600 - 500.
    let mut topology = nodes(&[500, 0, 600]);
    link(&mut topology, 1, 2).unwrap();
    link(&mut topology, 2, 100).unwrap();
    link(&mut topology, 3, 100).unwrap();
    let slack_of = |topology: &Topology, from: u64| {
        topology
            .timing()
            .slack(tutti_graph_spec::Site::Wire(wire(topology, from, 100)))
    };
    assert_eq!(slack_of(&topology, 2), Some(Samples::new(100)));
    assert_eq!(slack_of(&topology, 3), Some(Samples::ZERO));
    // Removing the wire into 2 makes 2 arrive at 0, so its wire into the output waits the whole 600.
    assert!(topology.disconnect(wire(&topology, 1, 2)).unwrap());
    assert_eq!(slack_of(&topology, 2), Some(Samples::new(600)));
    assert_eq!(slack_of(&topology, 3), Some(Samples::ZERO));
}
