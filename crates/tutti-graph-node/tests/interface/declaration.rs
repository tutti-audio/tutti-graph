//! D3, R7, R8, D49: the declaration chain, `DeclarationError` and the port indices.

use tutti_buffers::ChannelMap;
use tutti_graph_node::{
    AudioInput, Declaration, DeclarationBuilder, DeclarationError, FixedRate, MAX_PORTS_PER_KIND,
    OutputRate, PortIndex, PortKind, PrepareError, TooManyPorts, WrongPortCount,
};
use tutti_test_support::range_contract::{RangeContract, check_range_contract};
use tutti_units::{Latency, Samples};

fn capacity() -> FixedRate {
    FixedRate::new(16).unwrap()
}

fn too_many(port_kind: PortKind, count: usize) -> Result<Declaration, DeclarationError> {
    Err(DeclarationError::TooManyPorts(TooManyPorts {
        port_kind,
        count,
    }))
}

/// A builder with `count` ports of `kind`.
fn with_ports(kind: PortKind, count: usize) -> DeclarationBuilder {
    (0..count).fold(Declaration::builder(), |chain, _| match kind {
        PortKind::AudioInput => chain.audio_input(ChannelMap::MONO),
        PortKind::AudioOutput => chain.audio_output(ChannelMap::MONO),
        PortKind::AudioInPlace => chain.audio_in_place(ChannelMap::MONO),
        PortKind::EventInput => chain.event_input(),
        PortKind::EventOutput => chain.event_output(capacity()),
        PortKind::EventInPlace => chain.event_in_place(FixedRate::ZERO),
    })
}

#[test]
fn max_ports_per_kind_build_and_one_more_is_refused() {
    for kind in PortKind::ALL {
        let full = with_ports(kind, MAX_PORTS_PER_KIND).build().unwrap();
        let len = match kind {
            PortKind::AudioInput => full.audio_inputs().len(),
            PortKind::AudioOutput => full.audio_outputs().len(),
            PortKind::AudioInPlace => full.audio_in_place().len(),
            PortKind::EventInput => full.event_inputs().len(),
            PortKind::EventOutput => full.event_outputs().len(),
            PortKind::EventInPlace => full.event_in_place().len(),
        };
        assert_eq!(len, MAX_PORTS_PER_KIND, "{kind}");
        assert_eq!(
            with_ports(kind, MAX_PORTS_PER_KIND + 1).build(),
            too_many(kind, MAX_PORTS_PER_KIND + 1),
            "{kind}"
        );
        assert_eq!(
            with_ports(kind, 3 * MAX_PORTS_PER_KIND).build(),
            too_many(kind, 3 * MAX_PORTS_PER_KIND),
            "{kind}"
        );
    }
}

#[test]
fn the_chain_never_refuses_before_build() {
    // Every call of the chain returns the builder: the refusal is `build`'s alone.
    let chain: DeclarationBuilder = with_ports(PortKind::AudioInput, MAX_PORTS_PER_KIND + 10);
    assert!(chain.build().is_err());
}

#[test]
fn when_several_kinds_are_over_the_first_in_kind_order_is_named() {
    let chain = with_ports(PortKind::EventOutput, MAX_PORTS_PER_KIND + 1);
    let chain =
        (0..=MAX_PORTS_PER_KIND).fold(chain, |chain, _| chain.audio_output(ChannelMap::MONO));
    assert_eq!(
        chain.build(),
        too_many(PortKind::AudioOutput, MAX_PORTS_PER_KIND + 1)
    );
}

#[test]
fn too_many_ports_reaches_prepare_error_through_the_question_mark() {
    fn prepare() -> Result<Declaration, PrepareError> {
        Ok(with_ports(PortKind::EventInput, MAX_PORTS_PER_KIND + 1).build()?)
    }
    assert!(matches!(
        prepare(),
        Err(PrepareError::Declaration(DeclarationError::TooManyPorts(
            TooManyPorts {
                port_kind: PortKind::EventInput,
                ..
            }
        )))
    ));
}

#[test]
fn indices_are_refused_unless_the_count_is_n() {
    let declaration = Declaration::builder()
        .audio_input(ChannelMap::MONO)
        .audio_input(ChannelMap::STEREO)
        .build()
        .unwrap();
    let inputs = declaration.audio_inputs();
    assert_eq!(
        inputs.indices::<1>(),
        Err(WrongPortCount {
            expected: 1,
            found: 2
        })
    );
    assert_eq!(
        inputs.indices::<3>(),
        Err(WrongPortCount {
            expected: 3,
            found: 2
        })
    );
    assert_eq!(
        inputs.indices::<0>(),
        Err(WrongPortCount {
            expected: 0,
            found: 2
        })
    );
    assert!(inputs.indices::<2>().is_ok());
    // A kind the node does not have: zero indices are the empty array.
    assert_eq!(declaration.audio_outputs().indices::<0>(), Ok([]));
    assert_eq!(
        declaration.audio_outputs().indices::<1>(),
        Err(WrongPortCount {
            expected: 1,
            found: 0
        })
    );
}

#[test]
fn a_port_count_error_reaches_prepare_error_through_the_question_mark() {
    fn prepare() -> Result<[AudioInput; 2], PrepareError> {
        let declaration = Declaration::builder()
            .audio_input(ChannelMap::MONO)
            .build()?;
        Ok(declaration.audio_inputs().indices()?)
    }
    assert!(matches!(prepare(), Err(PrepareError::PortCount(_))));
}

#[test]
fn indices_and_iter_give_the_positions_in_order_with_their_maps() {
    let maps = [ChannelMap::MONO, ChannelMap::STEREO, ChannelMap::EMPTY];
    let declaration = maps
        .iter()
        .fold(Declaration::builder(), |chain, map| {
            chain.audio_output(*map)
        })
        .build()
        .unwrap();
    let outputs = declaration.audio_outputs();
    let indices = outputs.indices::<3>().unwrap();
    for (position, index) in indices.into_iter().enumerate() {
        assert_eq!(index.position(), position);
        assert_eq!(outputs.get(index), Some(&maps[position]));
    }
    let iterated: Vec<_> = outputs.iter().map(|(i, m)| (i, *m)).collect();
    let expected: Vec<_> = indices.into_iter().zip(maps).collect();
    assert_eq!(iterated, expected);
}

#[test]
fn an_index_of_another_declaration_names_the_position_in_this_one() {
    let wide = with_ports(PortKind::AudioInput, 3).build().unwrap();
    let narrow = Declaration::builder()
        .audio_input(ChannelMap::STEREO)
        .build()
        .unwrap();
    let [_, second, third] = wide.audio_inputs().indices().unwrap();
    assert_eq!(narrow.audio_inputs().get(second), None);
    assert_eq!(narrow.audio_inputs().get(third), None);
    let [first] = narrow.audio_inputs().indices().unwrap();
    assert_eq!(wide.audio_inputs().get(first), Some(&ChannelMap::MONO));
}

#[test]
fn the_declaration_states_what_the_chain_gave() {
    let declaration = Declaration::builder()
        .latency(Latency::new(Samples::new(128)).unwrap())
        .audio_input(ChannelMap::STEREO)
        .event_input()
        .event_input()
        .event_output(capacity())
        .build()
        .unwrap();
    assert_eq!(
        declaration.latency(),
        Latency::new(Samples::new(128)).unwrap()
    );
    assert_eq!(declaration.audio_inputs().len(), 1);
    assert!(declaration.audio_outputs().is_empty());
    assert_eq!(declaration.event_inputs().len(), 2);
    let [out] = declaration.event_outputs().indices().unwrap();
    assert_eq!(
        declaration.event_outputs().get(out),
        Some(&OutputRate::Fixed(capacity()))
    );
}

#[test]
fn two_declarations_are_equal_when_every_fact_is() {
    let build = |latency: u64| {
        Declaration::builder()
            .latency(Latency::new(Samples::new(latency as usize)).unwrap())
            .audio_input(ChannelMap::STEREO)
            .build()
            .unwrap()
    };
    assert_eq!(build(0), build(0));
    assert_ne!(build(0), build(1));
}

#[test]
fn a_fixed_rate_keeps_its_range() {
    check_range_contract(&RangeContract {
        new: FixedRate::new,
        get: FixedRate::get,
        valid: &[0, 1, 256, 1_048_576],
        invalid: &[1_048_577, u32::MAX],
    });
}

#[test]
fn a_ports_list_iterates_by_reference_in_order_with_the_index_of_each_port() {
    let declaration = Declaration::builder()
        .audio_input(ChannelMap::MONO)
        .audio_input(ChannelMap::STEREO)
        .audio_input(ChannelMap::MONO)
        .event_output(capacity())
        .build()
        .unwrap();
    let [a, b, c] = declaration.audio_inputs().indices().unwrap();
    let mut seen = Vec::new();
    for (port, map) in declaration.audio_inputs().iter() {
        seen.push((port, *map));
    }
    assert_eq!(
        seen,
        [
            (a, ChannelMap::MONO),
            (b, ChannelMap::STEREO),
            (c, ChannelMap::MONO)
        ]
    );
    // The loop and `iter` are one iterator, and it knows its length at every step.
    let mut iter = declaration.audio_inputs().iter();
    assert_eq!(iter.len(), 3);
    iter.next();
    assert_eq!(iter.len(), 2);
    assert_eq!(
        iter.collect::<Vec<_>>(),
        [(b, &ChannelMap::STEREO), (c, &ChannelMap::MONO)]
    );
    // An empty list yields nothing, and a list of events yields its capacities.
    assert_eq!(declaration.event_inputs().iter().count(), 0);
    let [only] = declaration.event_outputs().indices().unwrap();
    assert_eq!(
        declaration.event_outputs().iter().collect::<Vec<_>>(),
        [(only, &OutputRate::Fixed(capacity()))]
    );
}

#[test]
fn the_indices_of_a_full_list_are_its_positions_up_to_the_last() {
    let full = with_ports(PortKind::AudioInput, MAX_PORTS_PER_KIND)
        .build()
        .unwrap();
    let positions: Vec<usize> = full
        .audio_inputs()
        .iter()
        .map(|(port, _)| port.position())
        .collect();
    assert_eq!(positions, (0..MAX_PORTS_PER_KIND).collect::<Vec<_>>());
    let all = full.audio_inputs().indices::<MAX_PORTS_PER_KIND>().unwrap();
    assert_eq!(
        all[MAX_PORTS_PER_KIND - 1].position(),
        MAX_PORTS_PER_KIND - 1
    );
}

#[test]
fn a_port_index_prints_its_kind_and_position() {
    let declaration = Declaration::builder()
        .audio_input(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .event_input()
        .event_output(capacity())
        .build()
        .unwrap();
    let [input] = declaration.audio_inputs().indices().unwrap();
    let [_, output] = declaration.audio_outputs().indices().unwrap();
    let [event_input] = declaration.event_inputs().indices().unwrap();
    let [event_output] = declaration.event_outputs().indices().unwrap();
    assert_eq!(input.to_string(), "audio input 0");
    assert_eq!(output.to_string(), "audio output 1");
    assert_eq!(event_input.to_string(), "event input 0");
    assert_eq!(event_output.to_string(), "event output 0");
    let in_place = Declaration::builder()
        .audio_in_place(ChannelMap::MONO)
        .event_in_place(FixedRate::ZERO)
        .event_in_place(FixedRate::ZERO)
        .build()
        .unwrap();
    let [audio] = in_place.audio_in_place().indices().unwrap();
    let [_, events] = in_place.event_in_place().indices().unwrap();
    assert_eq!(audio.to_string(), "in-place audio 0");
    assert_eq!(events.to_string(), "in-place event 1");
}
