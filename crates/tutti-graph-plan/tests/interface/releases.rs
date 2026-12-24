//! The rates of a node with a final call: every value of its event sources has room for the
//! releases.

use tutti_graph_node::{Declaration, FixedRate, Rate};
use tutti_graph_plan::{Weights, draft};
use tutti_graph_spec::{Lifetimes, NodeKey, Plan, Port, Topology, Wire};

/// A source of rate 4 wired to a sink, with `releases` for its final call.
fn pair(releases: Option<u32>) -> (Topology, Port<tutti_graph_node::EventSource>) {
    let mut source = Declaration::new();
    let out = source.event_output(FixedRate::new(4).unwrap());
    if let Some(releases) = releases {
        source.set_final_call(FixedRate::new(releases).unwrap());
    }
    let mut sink = Declaration::new();
    let input = sink.event_input();
    let mut topology = Topology::new();
    let (from, to) = (NodeKey::new(1), NodeKey::new(2));
    topology.add_node(from, source).unwrap();
    topology.add_node(to, sink).unwrap();
    let from = Port::new(from, out.into());
    topology
        .connect(Wire::event(
            from,
            Port::new(to, tutti_graph_node::EventSink::from(input)),
        ))
        .unwrap();
    (topology, from)
}

#[test]
fn a_draft_sized_without_release_room_is_refused() {
    let (topology, from) = pair(Some(3));
    let lifetimes = Lifetimes::new();
    let (without, _) = pair(None);
    let without = draft(&without, &lifetimes, &Weights::default()).unwrap();
    assert!(Plan::verify(&topology, &lifetimes, without).is_err());
    let with = draft(&topology, &lifetimes, &Weights::default()).unwrap();
    let plan = Plan::verify(&topology, &lifetimes, with).unwrap();
    assert_eq!(plan.event_rate(from), Some(Rate::new(7)));
    assert_eq!(plan.final_call(NodeKey::new(1)), FixedRate::new(3));
    assert_eq!(plan.final_call(NodeKey::new(2)), None);
}
