//! D80 (the plan's side): a rate floor under an event source sizes its line, its taps and what they
//! reach, the push limit stays the source's own rate, and the verifier checks a draft against the
//! same floors.

use tutti_buffers::ChannelMap;
use tutti_graph_node::{Declaration, EventSource, FixedRate, Rate};
use tutti_graph_plan::{Strategy, Weights, compile, draft};
use tutti_graph_spec::{NodeKey, Operation, Plan, Port, RateFloors, Topology, Wire};
use tutti_units::{Latency, Samples};

/// A source S of rate 2 whose events reach M directly, while M's audio comes through a node of 64
/// frames' latency: the event wire is delayed 64 frames, through a line of S.
fn delayed_events() -> (Topology, Port<EventSource>) {
    let mut topology = Topology::new();
    let source = Declaration::new(Latency::ZERO)
        .event_output(FixedRate::new(2).unwrap())
        .build()
        .unwrap();
    let [events] = source.event_outputs().indices().unwrap();
    let late = Declaration::new(Latency::new(Samples::new(64)).unwrap())
        .audio_input(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [late_out] = late.audio_outputs().indices().unwrap();
    let sink = Declaration::new(Latency::ZERO)
        .audio_input(ChannelMap::MONO)
        .event_input()
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [sink_audio] = sink.audio_inputs().indices().unwrap();
    let [sink_events] = sink.event_inputs().indices().unwrap();
    let [sink_out] = sink.audio_outputs().indices().unwrap();
    let (s, l, m) = (NodeKey::new(1), NodeKey::new(2), NodeKey::new(3));
    topology.add_node(s, source).unwrap();
    topology.add_node(l, late).unwrap();
    topology.add_node(m, sink).unwrap();
    let output = topology
        .add_output(NodeKey::new(9), ChannelMap::MONO)
        .unwrap();
    let from = Port::new(s, events);
    topology
        .connect(Wire::event(from, Port::new(m, sink_events)))
        .unwrap();
    topology
        .connect(Wire::audio(
            Port::new(l, late_out),
            Port::new(m, sink_audio),
        ))
        .unwrap();
    topology
        .connect(Wire::audio(Port::new(m, sink_out), output))
        .unwrap();
    (topology, from.end())
}

/// The size of every event delay's value in `plan`.
fn tap_sizes(plan: &Plan) -> Vec<Rate> {
    let draft = plan.draft();
    draft
        .tasks
        .operations()
        .filter_map(|(_, operation)| match operation {
            Operation::DelayEvents(delay) => draft.program.events.get(delay.output),
            _ => None,
        })
        .collect()
}

#[test]
fn a_floor_sizes_every_tap_and_sum_after_its_source() {
    let (topology, source) = delayed_events();
    let plain = compile(
        &topology,
        &RateFloors::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    assert_eq!(tap_sizes(&plain), [Rate::new(2)]);
    let mut floors = RateFloors::new();
    floors.set(source, Rate::new(5));
    let floored = compile(
        &topology,
        &floors,
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    assert_eq!(tap_sizes(&floored), [Rate::new(5)]);
    let line = floored.event_lines().get(source).unwrap();
    assert_eq!(line.size, Rate::new(5));
    // What the node may push is still its own rate.
    assert_eq!(floored.push_limit(source), Some(Rate::new(2)));
}

#[test]
fn a_draft_sized_without_the_floor_is_refused() {
    let (topology, source) = delayed_events();
    let mut floors = RateFloors::new();
    floors.set(source, Rate::new(5));
    let unfloored = draft(
        &topology,
        &RateFloors::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    assert!(Plan::verify(&topology, &floors, unfloored).is_err());
    let floored = draft(
        &topology,
        &floors,
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    assert!(Plan::verify(&topology, &floors, floored).is_ok());
}

#[test]
fn a_nodes_push_limits_come_in_port_order_outputs_then_in_place_ports() {
    let declaration = Declaration::new(Latency::ZERO)
        .event_mut(FixedRate::new(7).unwrap())
        .event_output(FixedRate::new(3).unwrap())
        .event_output(FixedRate::new(4).unwrap())
        .build()
        .unwrap();
    let [first, second] = declaration.event_outputs().indices().unwrap();
    let [in_place] = declaration.event_muts().indices().unwrap();
    let mut topology = Topology::new();
    topology.add_node(NodeKey::new(5), declaration).unwrap();
    let plan = compile(
        &topology,
        &RateFloors::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    let limits: Vec<(EventSource, Rate)> = plan.push_limits(NodeKey::new(5)).collect();
    assert_eq!(
        limits,
        [
            (EventSource::from(first), Rate::new(3)),
            (EventSource::from(second), Rate::new(4)),
            (EventSource::from(in_place), Rate::new(7)),
        ]
    );
}
