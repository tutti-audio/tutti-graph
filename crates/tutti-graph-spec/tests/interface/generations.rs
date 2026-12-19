//! The plans a wire delivers the events of: a range of generations, which wrap.

use tutti_graph_node::Rate;
use tutti_graph_spec::{DrainingWire, GenerationRange, NodeKey, Port};
use tutti_rt_seqlock::Generation;
use tutti_units::Samples;

/// A draining wire that entered at `since` and was last in the plan of `until`.
fn range(since: u32, until: u32) -> GenerationRange {
    let declaration = tutti_graph_node::Declaration::builder()
        .event_input()
        .event_output(tutti_graph_node::FixedRate::new(1).unwrap())
        .build()
        .unwrap();
    let [input] = declaration.event_inputs().indices().unwrap();
    let [output] = declaration.event_outputs().indices().unwrap();
    DrainingWire::new(
        Port::new(NodeKey::new(1), output),
        Port::new(NodeKey::new(2), input),
        Samples::new(16),
        Rate::new(1),
        Some(Generation::new(since)),
        Generation::new(until),
    )
    .generations()
}

#[test]
fn a_range_holds_its_bounds_and_nothing_outside() {
    let generations = range(5, 9);
    for (fed, inside) in [(4, false), (5, true), (7, true), (9, true), (10, false)] {
        assert_eq!(
            generations.contains(Generation::new(fed)),
            inside,
            "plan {fed}"
        );
    }
}

#[test]
fn a_range_across_the_wrap_of_generations_holds_its_bounds() {
    let generations = range(u32::MAX - 1, 1);
    for (fed, inside) in [
        (u32::MAX - 2, false),
        (u32::MAX - 1, true),
        (u32::MAX, true),
        (0, true),
        (1, true),
        (2, false),
    ] {
        assert_eq!(
            generations.contains(Generation::new(fed)),
            inside,
            "plan {fed}"
        );
    }
}

#[test]
fn a_connected_wire_delivers_every_plan_from_its_first() {
    let generations = GenerationRange::starting_at(Generation::new(u32::MAX));
    assert!(!generations.contains(Generation::new(u32::MAX - 1)));
    assert!(generations.contains(Generation::new(u32::MAX)));
    assert!(generations.contains(Generation::new(3)));
    assert!(GenerationRange::ALL.contains(Generation::new(0)));
}
