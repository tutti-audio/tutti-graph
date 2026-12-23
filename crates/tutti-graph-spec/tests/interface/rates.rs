//! The rate of every event port, computed from the wiring in one pass: a hand figure on a small graph, and the declaration of
//! an in-place port as the relative rate `a = 1` over its own input.

use tutti_graph_node::{Declaration, EventSink, EventSource, FixedRate, Rate, RelativeRate};
use tutti_graph_spec::{DrainingWire, Lifetimes, NodeKey, Port, Topology, Wire};
use tutti_rt_seqlock::Generation;
use tutti_units::Samples;

fn key(n: u64) -> NodeKey {
    NodeKey::new(n)
}

fn source(kappa: u32) -> Declaration {
    let mut declaration = Declaration::new();
    declaration.event_output(FixedRate::new(kappa).unwrap());
    declaration
}

/// `a` events out for each event in, plus `b`.
fn relative(a: u32, b: u32) -> Declaration {
    let mut declaration = Declaration::new();
    let input = declaration.event_input();
    declaration.event_output(RelativeRate::new(FixedRate::new(b).unwrap()).with_term(input, a));
    declaration
}

/// The first event source of node `n`: its first output, else its first in-place port.
fn event_source(topology: &Topology, n: u64) -> Port<EventSource> {
    let declaration = topology.declaration(key(n)).unwrap();
    let outputs = declaration
        .event_outputs()
        .iter()
        .map(|(port, _)| EventSource::from(port));
    let in_place = declaration
        .event_in_places()
        .iter()
        .map(|(port, _)| EventSource::from(port));
    Port::new(key(n), outputs.chain(in_place).next().unwrap())
}

/// The first event sink of node `n`: its first input, else its first in-place port.
fn event_sink(topology: &Topology, n: u64) -> Port<EventSink> {
    let declaration = topology.declaration(key(n)).unwrap();
    let inputs = declaration
        .event_inputs()
        .iter()
        .map(|(port, ())| EventSink::from(port));
    let in_place = declaration
        .event_in_places()
        .iter()
        .map(|(port, _)| EventSink::from(port));
    Port::new(key(n), inputs.chain(in_place).next().unwrap())
}

fn wire(topology: &mut Topology, from: u64, to: u64) {
    let wire = Wire::event(event_source(topology, from), event_sink(topology, to));
    topology.connect(wire).unwrap();
}

/// Sources of 5 and 7 into a node of `a = 2, b = 1` (12 in, 25 out), which feeds a node of `a = 3, b = 0` (75 out) and an
/// in-place port that adds 4 (25 in, 29 out); a node of `a = 2, b = 6` with no wire in has rate 6.
#[test]
fn rates_follow_the_wires_through_sums_chains_and_in_place_ports() {
    let mut topology = Topology::new();
    topology.add_node(key(1), source(5)).unwrap();
    topology.add_node(key(2), source(7)).unwrap();
    topology.add_node(key(3), relative(2, 1)).unwrap();
    topology.add_node(key(4), relative(3, 0)).unwrap();
    topology
        .add_node(key(5), {
            let mut declaration = Declaration::new();
            declaration.event_in_place(FixedRate::new(4).unwrap());
            declaration
        })
        .unwrap();
    topology.add_node(key(6), relative(2, 6)).unwrap();
    for (from, to) in [(1, 3), (2, 3), (3, 4), (3, 5)] {
        wire(&mut topology, from, to);
    }
    let rates = topology.event_rates(&Lifetimes::new());
    let at = |n| rates.source(event_source(&topology, n)).unwrap();
    assert_eq!(at(1), Rate::new(5));
    assert_eq!(at(2), Rate::new(7));
    assert_eq!(rates.sink(event_sink(&topology, 3)), Some(Rate::new(12)));
    assert_eq!(at(3), Rate::new(25));
    assert_eq!(at(4), Rate::new(75));
    assert_eq!(rates.sink(event_sink(&topology, 5)), Some(Rate::new(25)));
    assert_eq!(at(5), Rate::new(29));
    assert_eq!(at(6), Rate::new(6));
    assert_eq!(rates.first_saturated(), None);
    // An edit changes the answer of the next call, not of the one made.
    let before = rates.clone();
    assert!(
        topology
            .disconnect(Wire::event(
                event_source(&topology, 2),
                event_sink(&topology, 3)
            ))
            .unwrap()
    );
    let after = topology.event_rates(&Lifetimes::new());
    assert_eq!(
        after.source(event_source(&topology, 3)),
        Some(Rate::new(11))
    );
    assert_eq!(
        after.source(event_source(&topology, 5)),
        Some(Rate::new(15))
    );
    assert_eq!(
        before.source(event_source(&topology, 3)),
        Some(Rate::new(25))
    );
}

/// A product past `usize` stays at the top and is named; a sum of two such rates does too.
#[test]
fn a_rate_that_passes_usize_saturates_and_is_named() {
    let mut topology = Topology::new();
    topology.add_node(key(1), source(1 << 20)).unwrap();
    for n in 2..=4 {
        topology.add_node(key(n), relative(u32::MAX, 0)).unwrap();
    }
    for (from, to) in [(1, 2), (2, 3), (3, 4)] {
        wire(&mut topology, from, to);
    }
    let rates = topology.event_rates(&Lifetimes::new());
    assert!(
        !rates
            .source(event_source(&topology, 2))
            .unwrap()
            .is_saturated()
    );
    assert!(
        rates
            .source(event_source(&topology, 3))
            .unwrap()
            .is_saturated()
    );
    assert!(
        rates
            .source(event_source(&topology, 4))
            .unwrap()
            .is_saturated()
    );
    assert_eq!(rates.first_saturated(), Some(key(3)));
}

/// Sources of 10 and 100 into the two inputs of a node whose rate is `2 × in1 + 3 × in2 + 1` have rate 321 at its output;
/// the verifier's own pass reaches the same figure (the graph is the one a plan is verified against).
#[test]
fn a_weighted_pair_of_inputs_matches_its_hand_figure_through_propagation() {
    let mut declaration = Declaration::new();
    let first = declaration.event_input();
    let second = declaration.event_input();
    declaration.event_output(
        RelativeRate::new(FixedRate::new(1).unwrap())
            .with_term(first, 2)
            .with_term(second, 3),
    );
    let mut topology = Topology::new();
    topology.add_node(key(1), source(10)).unwrap();
    topology.add_node(key(2), source(100)).unwrap();
    topology.add_node(key(3), declaration).unwrap();
    topology.add_node(key(4), relative(2, 0)).unwrap();
    for (from, to) in [(1, first), (2, second)] {
        topology
            .connect(Wire::event(
                event_source(&topology, from),
                Port::new(key(3), to),
            ))
            .unwrap();
    }
    wire(&mut topology, 3, 4);
    let rates = topology.event_rates(&Lifetimes::new());
    assert_eq!(rates.sink(Port::new(key(3), first)), Some(Rate::new(10)));
    assert_eq!(rates.sink(Port::new(key(3), second)), Some(Rate::new(100)));
    assert_eq!(
        rates.source(event_source(&topology, 3)),
        Some(Rate::new(2 * 10 + 3 * 100 + 1))
    );
    assert_eq!(
        rates.source(event_source(&topology, 4)),
        Some(Rate::new(2 * 321))
    );
    // An input with no wire is rate 0: only `b` and the wired term remain.
    topology
        .disconnect(Wire::event(
            event_source(&topology, 2),
            Port::new(key(3), second),
        ))
        .unwrap();
    assert_eq!(
        topology
            .event_rates(&Lifetimes::new())
            .source(event_source(&topology, 3)),
        Some(Rate::new(2 * 10 + 1))
    );
}

#[test]
fn a_draining_wire_adds_its_rate_at_its_sink_and_after_but_not_at_its_source() {
    let mut topology = Topology::new();
    topology.add_node(key(1), source(2)).unwrap();
    topology.add_node(key(2), relative(1, 1)).unwrap();
    topology.add_node(key(3), source(5)).unwrap();
    let (from, to) = (event_source(&topology, 1), event_sink(&topology, 2));
    topology.connect(Wire::event(from, to)).unwrap();
    let relayed = event_source(&topology, 2);
    let gone = event_source(&topology, 3);

    let plain = topology.event_rates(&Lifetimes::new());
    assert_eq!(plain.sink(to), Some(Rate::new(2)));
    assert_eq!(plain.source(relayed), Some(Rate::new(3)));

    // A wire from node 3, of rate 5, left the plans after generation 4.
    let mut lifetimes = Lifetimes::new();
    lifetimes.add_draining(DrainingWire::new(
        gone,
        to,
        Samples::ZERO,
        Rate::new(5),
        None,
        Generation::new(4),
    ));
    let rates = topology.event_rates(&lifetimes);
    // The sink still receives up to 5 over it, beside the 2 of its wire, and passes 1 + 7 on.
    assert_eq!(rates.sink(to), Some(Rate::new(7)));
    assert_eq!(rates.source(relayed), Some(Rate::new(8)));
    // Its source pushes only its own rate.
    assert_eq!(rates.source(gone), Some(Rate::new(5)));
    assert_eq!(rates.source(from), Some(Rate::new(2)));
}

#[test]
fn a_draining_wire_into_another_sink_changes_nothing_here() {
    let mut topology = Topology::new();
    topology.add_node(key(1), source(2)).unwrap();
    topology.add_node(key(2), relative(1, 1)).unwrap();
    let (from, to) = (event_source(&topology, 1), event_sink(&topology, 2));
    topology.connect(Wire::event(from, to)).unwrap();
    let mut lifetimes = Lifetimes::new();
    lifetimes.add_draining(DrainingWire::new(
        from,
        Port::new(key(9), to.index),
        Samples::ZERO,
        Rate::new(5),
        None,
        Generation::new(4),
    ));
    let rates = topology.event_rates(&lifetimes);
    assert_eq!(rates.sink(to), Some(Rate::new(2)));
    assert_eq!(rates.source(event_source(&topology, 2)), Some(Rate::new(3)));
}
