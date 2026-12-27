//! D3, R7, R8, D49: the declaration, `DeclarationError` and the port indices.

use crate::config;
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    AudioInput, AudioSink, AudioSource, Declaration, DeclarationError, EventSink, EventSource,
    FixedRate, Io, MAX_PORTS_PER_KIND, Node, OutputRate, PortIndex, PortKind, PortLabel,
    PrepareContext, PrepareError, Processor, RenderMode, TooManyPorts, WrongPortCount,
};
use tutti_test_support::range_contract::{RangeContract, check_range_contract};
use tutti_units::{Latency, Samples};

fn output_rate() -> FixedRate {
    FixedRate::new(16).unwrap()
}

fn too_many_ports_error(port_kind: PortKind, count: usize) -> Result<(), DeclarationError> {
    Err(DeclarationError::TooManyPorts(TooManyPorts {
        port_kind,
        count,
    }))
}

/// Adds `count` ports of `kind` to `declaration`.
fn add_ports(declaration: &mut Declaration, kind: PortKind, count: usize) {
    for _ in 0..count {
        match kind {
            PortKind::AudioInput => {
                declaration.audio_input(ChannelMap::MONO);
            }
            PortKind::AudioOutput => {
                declaration.audio_output(ChannelMap::MONO);
            }
            PortKind::AudioInPlace => {
                declaration.audio_in_place(ChannelMap::MONO);
            }
            PortKind::EventInput => {
                declaration.event_input();
            }
            PortKind::EventOutput => {
                declaration.event_output(output_rate());
            }
            PortKind::EventInPlace => {
                declaration.event_in_place(FixedRate::ZERO);
            }
        }
    }
}

/// A declaration with `count` ports of `kind`.
fn with_ports(kind: PortKind, count: usize) -> Declaration {
    let mut declaration = Declaration::new();
    add_ports(&mut declaration, kind, count);
    declaration
}

#[test]
fn max_ports_per_kind_pass_the_check_and_one_more_is_refused() {
    for kind in PortKind::ALL {
        let full = with_ports(kind, MAX_PORTS_PER_KIND);
        assert_eq!(full.check(), Ok(()), "{kind}");
        let len = match kind {
            PortKind::AudioInput => full.audio_inputs().len(),
            PortKind::AudioOutput => full.audio_outputs().len(),
            PortKind::AudioInPlace => full.audio_in_places().len(),
            PortKind::EventInput => full.event_inputs().len(),
            PortKind::EventOutput => full.event_outputs().len(),
            PortKind::EventInPlace => full.event_in_places().len(),
        };
        assert_eq!(len, MAX_PORTS_PER_KIND, "{kind}");
        assert_eq!(
            with_ports(kind, MAX_PORTS_PER_KIND + 1).check(),
            too_many_ports_error(kind, MAX_PORTS_PER_KIND + 1),
            "{kind}"
        );
        assert_eq!(
            with_ports(kind, 3 * MAX_PORTS_PER_KIND).check(),
            too_many_ports_error(kind, 3 * MAX_PORTS_PER_KIND),
            "{kind}"
        );
    }
}

#[test]
fn adding_a_port_never_refuses_before_the_check() {
    // Every call that adds a port returns an index: the refusal is `check`'s alone.
    let declaration = with_ports(PortKind::AudioInput, MAX_PORTS_PER_KIND + 10);
    assert_eq!(
        declaration.check(),
        too_many_ports_error(PortKind::AudioInput, MAX_PORTS_PER_KIND + 10)
    );
}

#[test]
fn when_several_kinds_are_over_the_first_in_kind_order_is_named() {
    let mut declaration = with_ports(PortKind::EventOutput, MAX_PORTS_PER_KIND + 1);
    add_ports(
        &mut declaration,
        PortKind::AudioOutput,
        MAX_PORTS_PER_KIND + 1,
    );
    assert_eq!(
        declaration.check(),
        too_many_ports_error(PortKind::AudioOutput, MAX_PORTS_PER_KIND + 1)
    );
}

#[test]
fn too_many_ports_reaches_prepare_error_through_the_question_mark() {
    fn prepare() -> Result<(), PrepareError> {
        Ok(with_ports(PortKind::EventInput, MAX_PORTS_PER_KIND + 1).check()?)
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

/// A node that prepares `declaration` and a processor that must never run.
struct Offers(Declaration);

struct NeverRuns;

impl<F: Float> Processor<F> for NeverRuns {
    fn process(&mut self, _: &mut Io<'_, '_, F>) {
        panic!("a processor of a refused declaration ran");
    }
}

impl<F: Float> Node<F> for Offers {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        Ok((self.0.clone(), Box::new(NeverRuns)))
    }
}

#[test]
fn the_node_rig_refuses_a_declaration_that_fails_the_check_with_the_prepare_error() {
    for kind in PortKind::ALL {
        let mut node = Offers(with_ports(kind, MAX_PORTS_PER_KIND + 1));
        let refused = NodeRig::<f32>::prepare(&mut node, config(RenderMode::Realtime));
        assert!(
            matches!(
                refused,
                Err(PrepareError::Declaration(DeclarationError::TooManyPorts(TooManyPorts {
                    port_kind,
                    count,
                }))) if port_kind == kind && count == MAX_PORTS_PER_KIND + 1
            ),
            "{kind}: {:?}",
            refused.err()
        );
        let mut node = Offers(with_ports(kind, MAX_PORTS_PER_KIND));
        assert!(
            NodeRig::<f32>::prepare(&mut node, config(RenderMode::Realtime)).is_ok(),
            "{kind}"
        );
    }
}

#[test]
fn the_node_rig_refuses_a_rate_that_names_a_port_the_node_lacks() {
    let mut declaration = Declaration::new();
    let out = declaration.event_output(
        tutti_graph_node::RelativeRate::new(FixedRate::ZERO).with_term(
            tutti_graph_node::EventSink::Input(Declaration::new().event_input()),
            1,
        ),
    );
    let mut node = Offers(declaration);
    let refused = NodeRig::<f32>::prepare(&mut node, config(RenderMode::Offline));
    assert!(
        matches!(
            refused,
            Err(PrepareError::Declaration(
                DeclarationError::UnknownRateInput { output, .. }
            )) if output == out
        ),
        "{:?}",
        refused.err()
    );
}

#[test]
fn indices_are_refused_unless_the_count_is_n() {
    let mut declaration = Declaration::new();
    declaration.audio_input(ChannelMap::MONO);
    declaration.audio_input(ChannelMap::STEREO);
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
        let mut declaration = Declaration::new();
        declaration.audio_input(ChannelMap::MONO);
        Ok(declaration.audio_inputs().indices()?)
    }
    assert!(matches!(prepare(), Err(PrepareError::PortCount(_))));
}

#[test]
fn indices_and_iter_give_the_positions_in_order_with_their_maps() {
    let maps = [ChannelMap::MONO, ChannelMap::STEREO, ChannelMap::EMPTY];
    let mut declaration = Declaration::new();
    let added = maps.map(|map| declaration.audio_output(map));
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
    let wide = with_ports(PortKind::AudioInput, 3);
    let mut declaration = Declaration::new();
    declaration.audio_input(ChannelMap::STEREO);
    let [_, second, third] = wide.audio_inputs().indices().unwrap();
    assert_eq!(declaration.audio_inputs().get(second), None);
    assert_eq!(declaration.audio_inputs().get(third), None);
    let [first] = declaration.audio_inputs().indices().unwrap();
    assert_eq!(wide.audio_inputs().get(first), Some(&ChannelMap::MONO));
}

#[test]
fn the_declaration_states_what_it_was_given() {
    let mut declaration = Declaration::new();
    declaration.set_latency(Latency::new(Samples::new(128)).unwrap());
    declaration.audio_input(ChannelMap::STEREO);
    declaration.event_input();
    declaration.event_input();
    declaration.event_output(output_rate());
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
        Some(&OutputRate::Fixed(output_rate()))
    );
}

#[test]
fn an_input_is_found_by_its_label() {
    let [one, two, three] = [1, 2, 3].map(PortLabel::new);
    let mut declaration = Declaration::new();
    let signal = declaration.audio_input(ChannelMap::STEREO);
    let first = declaration.labelled_audio_input(ChannelMap::MONO, one);
    let second = declaration.labelled_audio_input(ChannelMap::STEREO, two);
    let again = declaration.labelled_audio_input(ChannelMap::MONO, one);
    let ports = declaration.audio_inputs().indices().unwrap();
    assert_eq!(ports, [signal, first, second, again]);
    let maps: Vec<_> = declaration.audio_inputs().iter().map(|(_, m)| *m).collect();
    let (mono, stereo) = (ChannelMap::MONO, ChannelMap::STEREO);
    assert_eq!(maps, [stereo, mono, stereo, mono]);
    let found = [one, two, three].map(|label| declaration.find_audio_input(label));
    assert_eq!(found, [Some(first), Some(second), None]);
    let labels = ports.map(|port| declaration.audio_input_label(port));
    assert_eq!(labels, [None, Some(one), Some(two), Some(one)]);
}

/// The main port of each signal and side is the first in-place port, else the first plain port,
/// and a control input is never one.
#[test]
fn the_main_port_is_the_signals() {
    let mut declaration = Declaration::new();
    assert_eq!(declaration.main_audio_input(), None);
    assert_eq!(declaration.main_audio_output(), None);
    assert_eq!(declaration.main_event_input(), None);
    assert_eq!(declaration.main_event_output(), None);

    let control = declaration.control_input(ChannelMap::MONO, PortLabel::new(1));
    assert!(declaration.is_control_input(control));
    assert_eq!(declaration.main_audio_input(), None);
    let signal = declaration.labelled_audio_input(ChannelMap::MONO, PortLabel::new(2));
    let side = declaration.audio_input(ChannelMap::MONO);
    assert!(!declaration.is_control_input(signal));
    assert!(!declaration.is_control_input(side));
    let output = declaration.audio_output(ChannelMap::MONO);
    declaration.audio_output(ChannelMap::MONO);
    let notes_in = declaration.event_input();
    declaration.event_input();
    let notes_out = declaration.event_output(output_rate());
    declaration.event_output(output_rate());
    assert_eq!(
        declaration.main_audio_input(),
        Some(AudioSink::Input(signal))
    );
    let main = declaration.main_audio_output();
    assert_eq!(main, Some(AudioSource::Output(output)));
    let main = declaration.main_event_input();
    assert_eq!(main, Some(EventSink::Input(notes_in)));
    let main = declaration.main_event_output();
    assert_eq!(main, Some(EventSource::Output(notes_out)));

    let audio = declaration.audio_in_place(ChannelMap::MONO);
    declaration.audio_in_place(ChannelMap::MONO);
    let events = declaration.event_in_place(FixedRate::ZERO);
    declaration.event_in_place(FixedRate::ZERO);
    let main = declaration.main_audio_input();
    assert_eq!(main, Some(AudioSink::InPlace(audio)));
    let main = declaration.main_audio_output();
    assert_eq!(main, Some(AudioSource::InPlace(audio)));
    let main = declaration.main_event_input();
    assert_eq!(main, Some(EventSink::InPlace(events)));
    let main = declaration.main_event_output();
    assert_eq!(main, Some(EventSource::InPlace(events)));
}

/// A control input is found by its label, and a declaration with one is not the declaration with
/// a plain labelled input.
#[test]
fn a_control_input_is_a_labelled_input() {
    let label = PortLabel::new(1);
    let mut control = Declaration::new();
    let port = control.control_input(ChannelMap::MONO, label);
    assert_eq!(control.find_audio_input(label), Some(port));
    assert_eq!(control.audio_input_label(port), Some(label));
    let mut plain = Declaration::new();
    plain.labelled_audio_input(ChannelMap::MONO, label);
    assert_ne!(control, plain);
}

#[test]
fn declarations_with_other_labels_are_not_equal() {
    let with_label = |label| {
        let mut declaration = Declaration::new();
        declaration.labelled_audio_input(ChannelMap::MONO, PortLabel::new(label));
        declaration
    };
    assert_eq!(with_label(1), with_label(1));
    assert_ne!(with_label(1), with_label(2));
}

#[test]
fn two_declarations_are_equal_when_every_fact_is() {
    let with_latency = |latency: u64| {
        let mut declaration = Declaration::new();
        declaration.set_latency(Latency::new(Samples::new(latency as usize)).unwrap());
        declaration.audio_input(ChannelMap::STEREO);
        declaration
    };
    assert_eq!(with_latency(0), with_latency(0));
    assert_ne!(with_latency(0), with_latency(1));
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
    let mut declaration = Declaration::new();
    let a = declaration.audio_input(ChannelMap::MONO);
    let b = declaration.audio_input(ChannelMap::STEREO);
    let c = declaration.audio_input(ChannelMap::MONO);
    declaration.event_output(output_rate());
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
        [(only, &OutputRate::Fixed(output_rate()))]
    );
}

#[test]
fn the_indices_of_a_full_list_are_its_positions_up_to_the_last() {
    let full = with_ports(PortKind::AudioInput, MAX_PORTS_PER_KIND);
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
    let mut declaration = Declaration::new();
    let input = declaration.audio_input(ChannelMap::MONO);
    declaration.audio_output(ChannelMap::MONO);
    let output = declaration.audio_output(ChannelMap::MONO);
    let event_input = declaration.event_input();
    let event_output = declaration.event_output(output_rate());
    assert_eq!(input.to_string(), "audio input 0");
    assert_eq!(output.to_string(), "audio output 1");
    assert_eq!(event_input.to_string(), "event input 0");
    assert_eq!(event_output.to_string(), "event output 0");
    let mut declaration = Declaration::new();
    let audio = declaration.audio_in_place(ChannelMap::MONO);
    declaration.event_in_place(FixedRate::ZERO);
    let events = declaration.event_in_place(FixedRate::ZERO);
    assert_eq!(audio.to_string(), "in-place audio 0");
    assert_eq!(events.to_string(), "in-place event 1");
}

#[test]
fn the_port_past_the_bound_gets_an_index_but_the_check_refuses_every_kind() {
    for kind in PortKind::ALL {
        let mut declaration = with_ports(kind, MAX_PORTS_PER_KIND);
        let past = match kind {
            PortKind::AudioInput => declaration.audio_input(ChannelMap::MONO).position(),
            PortKind::AudioOutput => declaration.audio_output(ChannelMap::MONO).position(),
            PortKind::AudioInPlace => declaration.audio_in_place(ChannelMap::MONO).position(),
            PortKind::EventInput => declaration.event_input().position(),
            PortKind::EventOutput => declaration.event_output(output_rate()).position(),
            PortKind::EventInPlace => declaration.event_in_place(FixedRate::ZERO).position(),
        };
        assert_eq!(past, MAX_PORTS_PER_KIND, "{kind}");
        assert_eq!(
            declaration.check(),
            too_many_ports_error(kind, MAX_PORTS_PER_KIND + 1),
            "{kind}"
        );
    }
}

#[test]
fn the_index_a_port_gets_when_added_is_the_one_the_finished_declaration_lists() {
    let mut declaration = Declaration::new();
    let inputs = [
        declaration.audio_input(ChannelMap::MONO),
        declaration.audio_input(ChannelMap::STEREO),
    ];
    let outputs = [declaration.audio_output(ChannelMap::MONO)];
    let in_place = [
        declaration.audio_in_place(ChannelMap::MONO),
        declaration.audio_in_place(ChannelMap::STEREO),
    ];
    let event_inputs = [declaration.event_input()];
    let event_outputs = [
        declaration.event_output(output_rate()),
        declaration.event_output(output_rate()),
    ];
    let event_in_place = [declaration.event_in_place(FixedRate::ZERO)];
    assert_eq!(declaration.audio_inputs().indices(), Ok(inputs));
    assert_eq!(declaration.audio_outputs().indices(), Ok(outputs));
    assert_eq!(declaration.audio_in_places().indices(), Ok(in_place));
    assert_eq!(declaration.event_inputs().indices(), Ok(event_inputs));
    assert_eq!(declaration.event_outputs().indices(), Ok(event_outputs));
    assert_eq!(declaration.event_in_places().indices(), Ok(event_in_place));
    let listed: Vec<_> = declaration
        .audio_inputs()
        .iter()
        .map(|(port, _)| port)
        .collect();
    assert_eq!(listed, inputs);
}
