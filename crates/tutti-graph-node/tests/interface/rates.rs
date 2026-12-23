//! D72, R138: the rate a node states for an event output, and what the check refuses of it.

use tutti_graph_node::{
    Declaration, DeclarationError, EventSink, EventSource, FixedRate, OutputRate, Rate,
    RelativeRate,
};

fn rate(events: u32) -> FixedRate {
    FixedRate::new(events).unwrap()
}

/// A node with two event inputs and one in-place event port that adds two events per window.
fn two_inputs_and_an_in_place() -> Declaration {
    let mut declaration = Declaration::new();
    declaration.event_input();
    declaration.event_input();
    declaration.event_in_place(rate(2));
    declaration
}

#[test]
fn a_relative_rate_is_its_constant_plus_each_factor_times_the_rate_of_its_input() {
    let ports = two_inputs_and_an_in_place();
    let [first, second] = ports.event_inputs().indices().unwrap();
    let weighted = RelativeRate::new(rate(1))
        .with_term(first, 2)
        .with_term(second, 3);
    let figure = weighted.apply(|sink| match sink {
        EventSink::Input(port) if port == first => Rate::new(10),
        EventSink::Input(port) if port == second => Rate::new(100),
        other => panic!("{other} is not a term"),
    });
    assert_eq!(figure, Rate::new(1 + 2 * 10 + 3 * 100));
    assert_eq!(weighted.constant(), rate(1));
    assert_eq!(
        weighted.terms().collect::<Vec<_>>(),
        [(EventSink::Input(first), 2), (EventSink::Input(second), 3)]
    );
}

#[test]
fn a_fixed_rate_follows_no_input() {
    let fixed = OutputRate::from(rate(7));
    assert_eq!(
        fixed.apply(|_| panic!("a fixed rate reads no input")),
        Rate::new(7)
    );
}

#[test]
fn the_rate_of_an_output_is_computed_from_the_rates_of_the_ports_it_names() {
    let ports = two_inputs_and_an_in_place();
    let [first, second] = ports.event_inputs().indices().unwrap();
    let [edit] = ports.event_in_places().indices().unwrap();
    let mut declaration = Declaration::new();
    declaration.event_input();
    declaration.event_input();
    declaration.event_in_place(rate(2));
    let merged = declaration.event_output(
        RelativeRate::new(FixedRate::ZERO)
            .with_term(first, 1)
            .with_term(second, 1),
    );
    let chord = declaration.event_output(RelativeRate::new(rate(4)).with_term(edit, 3));
    let arriving = |sink: EventSink| match sink {
        EventSink::Input(port) if port == first => Rate::new(5),
        EventSink::Input(_) => Rate::new(7),
        EventSink::InPlace(_) => Rate::new(11),
    };
    assert_eq!(
        declaration.event_rate(EventSource::Output(merged), arriving),
        Some(Rate::new(12))
    );
    assert_eq!(
        declaration.event_rate(EventSource::Output(chord), arriving),
        Some(Rate::new(4 + 3 * 11))
    );
    // The in-place port passes on what arrives at it and adds the two it states.
    assert_eq!(
        declaration.event_rate(EventSource::InPlace(edit), arriving),
        Some(Rate::new(11 + 2))
    );
}

#[test]
fn the_rate_of_a_port_the_node_lacks_is_none() {
    let mut declaration = Declaration::new();
    declaration.event_output(rate(1));
    let second = declaration.event_output(rate(1));
    let [edit] = two_inputs_and_an_in_place()
        .event_in_places()
        .indices()
        .unwrap();
    let mut declaration = Declaration::new();
    declaration.event_output(rate(1));
    assert_eq!(
        declaration.event_rate(EventSource::Output(second), |_| Rate::ZERO),
        None
    );
    assert_eq!(
        declaration.event_rate(EventSource::InPlace(edit), |_| Rate::ZERO),
        None
    );
}

#[test]
fn a_rate_that_names_a_port_the_node_lacks_is_refused_by_the_check_by_name() {
    let wide = two_inputs_and_an_in_place();
    let [_, second] = wide.event_inputs().indices().unwrap();
    let [edit] = wide.event_in_places().indices().unwrap();
    // The node below has one event input and no in-place port.
    let one_input = |rate: RelativeRate| {
        let mut declaration = Declaration::new();
        declaration.event_input();
        declaration.event_output(rate);
        declaration.check()
    };
    let refused = one_input(RelativeRate::new(FixedRate::ZERO).with_term(second, 1)).unwrap_err();
    let DeclarationError::UnknownRateInput { output, input } = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(input, EventSink::Input(second));
    assert_eq!(output.to_string(), "event output 0");
    assert_eq!(
        refused.to_string(),
        "the rate of event output 0 follows event input 1, which the node does not have"
    );
    assert!(matches!(
        one_input(RelativeRate::new(FixedRate::ZERO).with_term(edit, 1)),
        Err(DeclarationError::UnknownRateInput {
            input: EventSink::InPlace(_),
            ..
        })
    ));
}

#[test]
fn a_rate_that_names_one_port_twice_is_refused_by_the_check_by_name() {
    let ports = two_inputs_and_an_in_place();
    let [first, second] = ports.event_inputs().indices().unwrap();
    let mut declaration = Declaration::new();
    declaration.event_input();
    declaration.event_input();
    declaration.event_output(
        RelativeRate::new(FixedRate::ZERO)
            .with_term(first, 1)
            .with_term(second, 1)
            .with_term(first, 2),
    );
    let refused = declaration.check().unwrap_err();
    assert!(matches!(
        refused,
        DeclarationError::RepeatedRateInput { input, .. } if input == EventSink::Input(first)
    ));
    assert_eq!(
        refused.to_string(),
        "the rate of event output 0 names event input 0 twice"
    );
}

#[test]
fn rate_arithmetic_stops_at_saturated() {
    assert_eq!(Rate::new(3).saturating_add(Rate::new(4)), Rate::new(7));
    assert_eq!(Rate::new(3).saturating_mul(5), Rate::new(15));
    assert!(Rate::SATURATED.saturating_add(Rate::new(1)).is_saturated());
    assert!(Rate::new(u64::MAX / 2).saturating_mul(3).is_saturated());
    assert!(!Rate::new(u64::MAX - 1).is_saturated());
    let ports = two_inputs_and_an_in_place();
    let [first, _] = ports.event_inputs().indices().unwrap();
    let huge = RelativeRate::new(FixedRate::MAX).with_term(first, u32::MAX);
    assert!(huge.apply(|_| Rate::new(u64::MAX / 4)).is_saturated());
}
