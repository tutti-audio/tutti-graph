//! D3, R7, R8, D49: the declaration builder, `DeclarationError` and the port indices.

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

/// Adds `count` ports of `kind` to `builder`.
fn add_ports(builder: &mut DeclarationBuilder, kind: PortKind, count: usize) {
    for _ in 0..count {
        match kind {
            PortKind::AudioInput => {
                builder.audio_input(ChannelMap::MONO);
            }
            PortKind::AudioOutput => {
                builder.audio_output(ChannelMap::MONO);
            }
            PortKind::AudioInPlace => {
                builder.audio_in_place(ChannelMap::MONO);
            }
            PortKind::EventInput => {
                builder.event_input();
            }
            PortKind::EventOutput => {
                builder.event_output(capacity());
            }
            PortKind::EventInPlace => {
                builder.event_in_place(FixedRate::ZERO);
            }
        }
    }
}

/// A builder with `count` ports of `kind`.
fn with_ports(kind: PortKind, count: usize) -> DeclarationBuilder {
    let mut builder = Declaration::builder();
    add_ports(&mut builder, kind, count);
    builder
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
fn the_builder_never_refuses_before_build() {
    // Every call of the builder returns an index: the refusal is `build`'s alone.
    let builder = with_ports(PortKind::AudioInput, MAX_PORTS_PER_KIND + 10);
    assert!(builder.build().is_err());
}

#[test]
fn when_several_kinds_are_over_the_first_in_kind_order_is_named() {
    let mut builder = with_ports(PortKind::EventOutput, MAX_PORTS_PER_KIND + 1);
    add_ports(&mut builder, PortKind::AudioOutput, MAX_PORTS_PER_KIND + 1);
    assert_eq!(
        builder.build(),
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
    let mut d = Declaration::builder();
    d.audio_input(ChannelMap::MONO);
    d.audio_input(ChannelMap::STEREO);
    let declaration = d.build().unwrap();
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
        let mut d = Declaration::builder();
        d.audio_input(ChannelMap::MONO);
        let declaration = d.build()?;
        Ok(declaration.audio_inputs().indices()?)
    }
    assert!(matches!(prepare(), Err(PrepareError::PortCount(_))));
}

#[test]
fn indices_and_iter_give_the_positions_in_order_with_their_maps() {
    let maps = [ChannelMap::MONO, ChannelMap::STEREO, ChannelMap::EMPTY];
    let mut d = Declaration::builder();
    let added = maps.map(|map| d.audio_output(map));
    let declaration = d.build().unwrap();
    let outputs = declaration.audio_outputs();
    let indices = outputs.indices::<3>().unwrap();
    assert_eq!(indices, added);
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
    let mut d = Declaration::builder();
    d.audio_input(ChannelMap::STEREO);
    let narrow = d.build().unwrap();
    let [_, second, third] = wide.audio_inputs().indices().unwrap();
    assert_eq!(narrow.audio_inputs().get(second), None);
    assert_eq!(narrow.audio_inputs().get(third), None);
    let [first] = narrow.audio_inputs().indices().unwrap();
    assert_eq!(wide.audio_inputs().get(first), Some(&ChannelMap::MONO));
}

#[test]
fn the_declaration_states_what_the_builder_was_given() {
    let mut d = Declaration::builder();
    d.latency(Latency::new(Samples::new(128)).unwrap());
    d.audio_input(ChannelMap::STEREO);
    d.event_input();
    d.event_input();
    d.event_output(capacity());
    let declaration = d.build().unwrap();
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
        let mut d = Declaration::builder();
        d.latency(Latency::new(Samples::new(latency as usize)).unwrap());
        d.audio_input(ChannelMap::STEREO);
        d.build().unwrap()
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
    let mut d = Declaration::builder();
    let a = d.audio_input(ChannelMap::MONO);
    let b = d.audio_input(ChannelMap::STEREO);
    let c = d.audio_input(ChannelMap::MONO);
    d.event_output(capacity());
    let declaration = d.build().unwrap();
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
    let mut d = Declaration::builder();
    let input = d.audio_input(ChannelMap::MONO);
    d.audio_output(ChannelMap::MONO);
    let output = d.audio_output(ChannelMap::MONO);
    let event_input = d.event_input();
    let event_output = d.event_output(capacity());
    assert_eq!(input.to_string(), "audio input 0");
    assert_eq!(output.to_string(), "audio output 1");
    assert_eq!(event_input.to_string(), "event input 0");
    assert_eq!(event_output.to_string(), "event output 0");
    let mut d = Declaration::builder();
    let audio = d.audio_in_place(ChannelMap::MONO);
    d.event_in_place(FixedRate::ZERO);
    let events = d.event_in_place(FixedRate::ZERO);
    assert_eq!(audio.to_string(), "in-place audio 0");
    assert_eq!(events.to_string(), "in-place event 1");
}

#[test]
fn the_port_past_the_bound_gets_an_index_but_build_refuses_every_kind() {
    for kind in PortKind::ALL {
        let mut builder = with_ports(kind, MAX_PORTS_PER_KIND);
        let past = match kind {
            PortKind::AudioInput => builder.audio_input(ChannelMap::MONO).position(),
            PortKind::AudioOutput => builder.audio_output(ChannelMap::MONO).position(),
            PortKind::AudioInPlace => builder.audio_in_place(ChannelMap::MONO).position(),
            PortKind::EventInput => builder.event_input().position(),
            PortKind::EventOutput => builder.event_output(capacity()).position(),
            PortKind::EventInPlace => builder.event_in_place(FixedRate::ZERO).position(),
        };
        assert_eq!(past, MAX_PORTS_PER_KIND, "{kind}");
        assert_eq!(
            builder.build(),
            too_many(kind, MAX_PORTS_PER_KIND + 1),
            "{kind}"
        );
    }
}

#[test]
fn the_index_a_port_gets_when_added_is_the_one_the_finished_declaration_lists() {
    let mut d = Declaration::builder();
    let inputs = [
        d.audio_input(ChannelMap::MONO),
        d.audio_input(ChannelMap::STEREO),
    ];
    let outputs = [d.audio_output(ChannelMap::MONO)];
    let in_place = [
        d.audio_in_place(ChannelMap::MONO),
        d.audio_in_place(ChannelMap::STEREO),
    ];
    let event_inputs = [d.event_input()];
    let event_outputs = [d.event_output(capacity()), d.event_output(capacity())];
    let event_in_place = [d.event_in_place(FixedRate::ZERO)];
    let declaration = d.build().unwrap();
    assert_eq!(declaration.audio_inputs().indices(), Ok(inputs));
    assert_eq!(declaration.audio_outputs().indices(), Ok(outputs));
    assert_eq!(declaration.audio_in_place().indices(), Ok(in_place));
    assert_eq!(declaration.event_inputs().indices(), Ok(event_inputs));
    assert_eq!(declaration.event_outputs().indices(), Ok(event_outputs));
    assert_eq!(declaration.event_in_place().indices(), Ok(event_in_place));
    let listed: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(port, _)| port)
        .collect();
    assert_eq!(listed, inputs);
}
