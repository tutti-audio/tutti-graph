//! The edits of a `Spec` and their errors: a refused edit leaves the `Spec` equal.

use crate::fixture::{config, pass};
use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, EventCapacity, EventInput, EventOutput, PortKind,
};
use tutti_graph_spec::{
    AnyWire, AudioWire, EditError, EventWire, MapMismatch, NodeKey, Port, PortRef, Spec,
};
use tutti_units::Latency;

fn key(n: u64) -> NodeKey {
    NodeKey::new(n)
}

/// A spec of `count` pass-through stereo nodes keyed `0..count`, unwired.
fn nodes(count: u64) -> (Spec, AudioInput, AudioOutput) {
    let mut spec = Spec::new(config());
    let (_, input, output) = pass(ChannelMap::STEREO);
    for n in 0..count {
        spec.add(key(n), pass(ChannelMap::STEREO).0).unwrap();
    }
    (spec, input, output)
}

fn wire(from: u64, out: AudioOutput, to: u64, input: AudioInput) -> AudioWire {
    AudioWire::new(Port::new(key(from), out), Port::new(key(to), input))
}

/// Applies `edit`, asserts the error and that the spec is equal afterwards.
fn refused<T: std::fmt::Debug>(
    spec: &mut Spec,
    edit: impl FnOnce(&mut Spec) -> Result<T, EditError>,
) -> EditError {
    let before = spec.clone();
    let error = edit(spec).unwrap_err();
    assert_eq!(*spec, before, "a refused edit changed the spec");
    error
}

#[test]
fn a_duplicate_key_is_refused_across_nodes_and_outputs() {
    let (mut spec, ..) = nodes(1);
    spec.add_output(key(10), ChannelMap::MONO).unwrap();
    let node = pass(ChannelMap::STEREO).0;
    assert_eq!(
        refused(&mut spec, |s| s.add(key(0), node.clone())),
        EditError::DuplicateKey(key(0))
    );
    assert_eq!(
        refused(&mut spec, |s| s.add(key(10), node.clone())),
        EditError::DuplicateKey(key(10))
    );
    assert_eq!(
        refused(&mut spec, |s| s.add_output(key(0), ChannelMap::MONO)),
        EditError::DuplicateKey(key(0))
    );
    assert_eq!(
        refused(&mut spec, |s| s.add_output(key(10), ChannelMap::MONO)),
        EditError::DuplicateKey(key(10))
    );
}

#[test]
fn an_output_takes_wires_like_a_node_and_there_may_be_several() {
    let (mut spec, input, output) = nodes(1);
    let mono = spec.add_output(key(10), ChannelMap::STEREO).unwrap();
    let other = spec.add_output(key(11), ChannelMap::STEREO).unwrap();
    let discrete = spec
        .add_output(key(12), ChannelMap::Discrete(ChannelCount::from(3)))
        .unwrap();
    assert_eq!(mono.key, key(10));
    spec.connect(AudioWire::new(Port::new(key(0), output), mono))
        .unwrap();
    spec.connect(AudioWire::new(Port::new(key(0), output), other))
        .unwrap();
    assert_eq!(spec.audio_wires().count(), 2);
    assert_eq!(
        spec.outputs().map(|(k, _)| k).collect::<Vec<_>>(),
        [key(10), key(11), key(12)]
    );
    assert!(spec.is_output(key(12)));
    assert!(!spec.is_output(key(0)));
    // The output's one port has the map it was added with.
    assert_eq!(
        spec.declaration(key(12))
            .unwrap()
            .audio_inputs()
            .get(discrete.index),
        Some(&ChannelMap::Discrete(ChannelCount::from(3)))
    );
    let _ = input;
}

#[test]
fn connect_refuses_a_missing_node_then_a_missing_port() {
    let (mut spec, input, output) = nodes(2);
    let out = spec.add_output(key(10), ChannelMap::STEREO).unwrap();
    assert_eq!(
        refused(&mut spec, |s| s.connect(wire(7, output, 0, input))),
        EditError::NoSuchNode(key(7))
    );
    assert_eq!(
        refused(&mut spec, |s| s.connect(wire(0, output, 7, input))),
        EditError::NoSuchNode(key(7))
    );
    // A wide node whose second port indices are out of range for a pass-through node.
    let wide = Declaration::new(Latency::ZERO)
        .audio_output(ChannelMap::STEREO)
        .audio_output(ChannelMap::STEREO)
        .audio_input(ChannelMap::STEREO)
        .audio_input(ChannelMap::STEREO)
        .event_output(EventCapacity::new(4).unwrap())
        .build()
        .unwrap();
    let [_, second_out] = wide.audio_outputs().indices().unwrap();
    let [_, second_in] = wide.audio_inputs().indices().unwrap();
    let [event_out] = wide.event_outputs().indices().unwrap();
    spec.add(key(3), wide).unwrap();
    assert_eq!(
        refused(&mut spec, |s| s.connect(wire(0, second_out, 1, input))),
        EditError::NoSuchPort {
            port: PortRef {
                key: key(0),
                kind: PortKind::AudioOutput,
                position: 1
            },
            count: 1
        }
    );
    assert_eq!(
        refused(&mut spec, |s| s.connect(wire(0, output, 1, second_in))),
        EditError::NoSuchPort {
            port: PortRef {
                key: key(1),
                kind: PortKind::AudioInput,
                position: 1
            },
            count: 1
        }
    );
    // An output has no output port: a wire from it names a port past zero.
    assert_eq!(
        refused(&mut spec, |s| s
            .connect(AudioWire::new(Port::new(out.key, output), out))),
        EditError::NoSuchPort {
            port: PortRef {
                key: key(10),
                kind: PortKind::AudioOutput,
                position: 0
            },
            count: 0
        }
    );
    // An event wire onto a node with no event input.
    let event_wire = EventWire::new(
        Port::new(key(3), event_out),
        Port::new(
            key(0),
            tutti_graph_node::Declaration::new(Latency::ZERO)
                .event_input()
                .build()
                .unwrap()
                .event_inputs()
                .indices::<1>()
                .unwrap()[0],
        ),
    );
    assert_eq!(
        refused(&mut spec, |s| s.connect(event_wire)),
        EditError::NoSuchPort {
            port: PortRef {
                key: key(0),
                kind: PortKind::EventInput,
                position: 0
            },
            count: 0
        }
    );
    let _ = second_out;
}

#[test]
fn only_equal_channel_maps_join() {
    let maps = [
        ChannelMap::MONO,
        ChannelMap::STEREO,
        ChannelMap::Discrete(ChannelCount::STEREO),
        ChannelMap::Discrete(ChannelCount::from(3)),
    ];
    for (i, from) in maps.iter().enumerate() {
        for (j, to) in maps.iter().enumerate() {
            let mut spec = Spec::new(config());
            let (a, _, a_out) = pass(*from);
            let (b, b_in, _) = pass(*to);
            spec.add(key(1), a).unwrap();
            spec.add(key(2), b).unwrap();
            let w = wire(1, a_out, 2, b_in);
            if i == j {
                spec.connect(w).unwrap();
                assert_eq!(spec.audio_wires().count(), 1);
            } else {
                assert_eq!(
                    refused(&mut spec, |s| s.connect(w)),
                    EditError::ChannelMismatch(Box::new(MapMismatch {
                        from: *from,
                        to: *to
                    })),
                    "{from:?} into {to:?}"
                );
            }
        }
    }
    // Stereo speakers into a discrete pair: equal widths, different maps.
    assert_ne!(maps[1], maps[2]);
    assert_eq!(maps[1].channels(), maps[2].channels());
}

#[test]
fn connect_adds_no_node() {
    let (mut spec, input, output) = nodes(2);
    spec.connect(wire(0, output, 1, input)).unwrap();
    assert_eq!(spec.nodes().count(), 2);
    assert_eq!(spec.outputs().count(), 0);
}

#[test]
fn a_duplicate_wire_is_refused_and_a_second_wire_between_other_ports_is_not() {
    let two = Declaration::new(Latency::ZERO)
        .audio_output(ChannelMap::STEREO)
        .audio_output(ChannelMap::STEREO)
        .audio_input(ChannelMap::STEREO)
        .audio_input(ChannelMap::STEREO)
        .build()
        .unwrap();
    let [o0, o1] = two.audio_outputs().indices().unwrap();
    let [i0, i1] = two.audio_inputs().indices().unwrap();
    let mut spec = Spec::new(config());
    spec.add(key(1), two.clone()).unwrap();
    spec.add(key(2), two).unwrap();
    let first = wire(1, o0, 2, i0);
    spec.connect(first).unwrap();
    assert_eq!(
        refused(&mut spec, |s| s.connect(first)),
        EditError::DuplicateWire(AnyWire::Audio(first))
    );
    spec.connect(wire(1, o1, 2, i1)).unwrap();
    spec.connect(wire(1, o0, 2, i1)).unwrap();
    assert_eq!(spec.audio_wires().count(), 3);
}

#[test]
fn a_cycle_is_refused_and_the_spec_is_unchanged() {
    for length in [1_u64, 2, 3, 50] {
        let (mut spec, input, output) = nodes(length);
        for n in 0..length - 1 {
            spec.connect(wire(n, output, n + 1, input)).unwrap();
        }
        let closing = wire(length - 1, output, 0, input);
        assert_eq!(
            refused(&mut spec, |s| s.connect(closing)),
            EditError::Cycle(AnyWire::Audio(closing)),
            "a cycle through {length} nodes"
        );
    }
}

#[test]
fn a_wire_from_a_node_to_itself_is_a_cycle() {
    let (mut spec, input, output) = nodes(1);
    let own = wire(0, output, 0, input);
    assert_eq!(
        refused(&mut spec, |s| s.connect(own)),
        EditError::Cycle(AnyWire::Audio(own))
    );
}

#[test]
fn an_event_wire_closes_a_cycle_with_audio_wires() {
    let both = Declaration::new(Latency::ZERO)
        .audio_input(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .event_input()
        .event_output(EventCapacity::new(4).unwrap())
        .build()
        .unwrap();
    let [input] = both.audio_inputs().indices().unwrap();
    let [output] = both.audio_outputs().indices().unwrap();
    let [e_in] = both.event_inputs().indices().unwrap();
    let [e_out] = both.event_outputs().indices().unwrap();
    let mut spec = Spec::new(config());
    spec.add(key(1), both.clone()).unwrap();
    spec.add(key(2), both).unwrap();
    spec.connect(wire(1, output, 2, input)).unwrap();
    let back = EventWire::new(Port::new(key(2), e_out), Port::new(key(1), e_in));
    assert_eq!(
        refused(&mut spec, |s| s.connect(back)),
        EditError::Cycle(AnyWire::Event(back))
    );
}

#[test]
fn disconnect_reports_and_reopens_the_reverse_wire() {
    let (mut spec, input, output) = nodes(2);
    let forward = wire(0, output, 1, input);
    let backward = wire(1, output, 0, input);
    spec.connect(forward).unwrap();
    assert!(matches!(spec.connect(backward), Err(EditError::Cycle(_))));
    assert!(spec.disconnect(forward).unwrap());
    assert!(!spec.disconnect(forward).unwrap());
    spec.connect(backward).unwrap();
}

#[test]
fn disconnect_names_a_missing_node_then_a_missing_port_and_changes_nothing() {
    let (mut spec, input, output) = nodes(2);
    let out = spec.add_output(key(10), ChannelMap::STEREO).unwrap();
    spec.connect(wire(0, output, 1, input)).unwrap();
    assert_eq!(
        refused(&mut spec, |s| s.disconnect(wire(7, output, 1, input))),
        EditError::NoSuchNode(key(7))
    );
    assert_eq!(
        refused(&mut spec, |s| s.disconnect(wire(0, output, 7, input))),
        EditError::NoSuchNode(key(7))
    );
    // A node that was removed is a missing node, though the wire was once in the spec.
    let mut removed = spec.clone();
    removed.remove(key(1)).unwrap();
    assert_eq!(
        refused(&mut removed, |s| s.disconnect(wire(0, output, 1, input))),
        EditError::NoSuchNode(key(1))
    );
    // A port past the node's ports names the node, the kind, the position and the count.
    let wide = Declaration::new(Latency::ZERO)
        .audio_output(ChannelMap::STEREO)
        .audio_output(ChannelMap::STEREO)
        .audio_input(ChannelMap::STEREO)
        .audio_input(ChannelMap::STEREO)
        .build()
        .unwrap();
    let [_, second_out] = wide.audio_outputs().indices().unwrap();
    let [_, second_in] = wide.audio_inputs().indices().unwrap();
    spec.add(key(3), wide).unwrap();
    assert_eq!(
        refused(&mut spec, |s| s.disconnect(wire(0, second_out, 1, input))),
        EditError::NoSuchPort {
            port: PortRef {
                key: key(0),
                kind: PortKind::AudioOutput,
                position: 1
            },
            count: 1
        }
    );
    assert_eq!(
        refused(&mut spec, |s| s.disconnect(wire(0, output, 1, second_in))),
        EditError::NoSuchPort {
            port: PortRef {
                key: key(1),
                kind: PortKind::AudioInput,
                position: 1
            },
            count: 1
        }
    );
    // An output has no output port.
    assert_eq!(
        refused(&mut spec, |s| s
            .disconnect(AudioWire::new(Port::new(out.key, output), out))),
        EditError::NoSuchPort {
            port: PortRef {
                key: key(10),
                kind: PortKind::AudioOutput,
                position: 0
            },
            count: 0
        }
    );
    // A wire between ports that exist and is not in the spec is `Ok(false)`, and the wire that is
    // there stays.
    assert!(!spec.disconnect(wire(1, output, 0, input)).unwrap());
    assert!(spec.contains_wire(wire(0, output, 1, input)));
}

#[test]
fn remove_drops_the_node_and_its_wires_and_reopens_what_they_blocked() {
    let (mut spec, input, output) = nodes(3);
    spec.connect(wire(0, output, 1, input)).unwrap();
    spec.connect(wire(1, output, 2, input)).unwrap();
    assert!(matches!(
        spec.connect(wire(2, output, 0, input)),
        Err(EditError::Cycle(_))
    ));
    spec.remove(key(1)).unwrap();
    assert_eq!(spec.audio_wires().count(), 0);
    assert!(spec.declaration(key(1)).is_none());
    // With the middle node gone nothing links 0 to 2, so the wire the cycle blocked is fine.
    spec.connect(wire(2, output, 0, input)).unwrap();
    assert_eq!(
        refused(&mut spec, |s| s.remove(key(1))),
        EditError::NoSuchNode(key(1))
    );
}

#[test]
fn removing_an_output_removes_its_wires() {
    let (mut spec, _, output) = nodes(1);
    let out = spec.add_output(key(10), ChannelMap::STEREO).unwrap();
    spec.connect(AudioWire::new(Port::new(key(0), output), out))
        .unwrap();
    spec.remove(key(10)).unwrap();
    assert_eq!(spec.audio_wires().count(), 0);
    assert_eq!(spec.outputs().count(), 0);
    assert_eq!(spec.nodes().count(), 1);
}

#[test]
fn the_order_of_keys_is_numeric_whatever_the_order_of_adds() {
    for order in [[10, 9, 100], [100, 10, 9], [9, 100, 10]] {
        let mut spec = Spec::new(config());
        for n in order {
            spec.add(key(n), pass(ChannelMap::MONO).0).unwrap();
        }
        assert_eq!(
            spec.nodes().map(|(k, _)| k.get()).collect::<Vec<_>>(),
            [9, 10, 100]
        );
    }
}

#[test]
fn a_spec_is_a_value_of_its_structure_not_of_the_order_of_its_edits() {
    let (_, input, output) = nodes(0);
    let build = |order: &[usize]| {
        let mut spec = Spec::new(config());
        for n in 0..3 {
            spec.add(key(n), pass(ChannelMap::STEREO).0).unwrap();
        }
        let wires = [
            wire(0, output, 1, input),
            wire(1, output, 2, input),
            wire(0, output, 2, input),
        ];
        for &i in order {
            spec.connect(wires[i]).unwrap();
        }
        spec
    };
    let reference = build(&[0, 1, 2]);
    assert_eq!(build(&[2, 1, 0]), reference);
    assert_eq!(build(&[1, 0, 2]), reference);
    // Connect-then-disconnect leaves no trace.
    let mut spec = build(&[0, 1, 2]);
    assert!(spec.disconnect(wire(0, output, 2, input)).unwrap());
    assert_ne!(spec, reference);
    spec.connect(wire(0, output, 2, input)).unwrap();
    assert_eq!(spec, reference);
}

// The join at an event input port holds at most `EventCapacity::MAX` events.

/// A node with one event output of `capacity` events.
fn event_source(capacity: usize) -> (Declaration, tutti_graph_node::EventOutput) {
    let declaration = Declaration::new(Latency::ZERO)
        .event_output(EventCapacity::new(capacity).unwrap())
        .build()
        .unwrap();
    let [output] = declaration.event_outputs().indices().unwrap();
    (declaration, output)
}

#[test]
fn a_join_of_event_wires_may_reach_the_ceiling_and_one_wire_more_is_refused() {
    let mut spec = Spec::new(config());
    let sink = Declaration::new(Latency::ZERO)
        .event_input()
        .build()
        .unwrap();
    let [input] = sink.event_inputs().indices().unwrap();
    spec.add(key(100), sink).unwrap();
    let big = EventCapacity::MAX.get();
    // Two outputs that together hold the ceiling fill it exactly.
    for n in 0..2 {
        let (declaration, output) = event_source(big / 2);
        spec.add(key(n), declaration).unwrap();
        spec.connect(EventWire::new(
            Port::new(key(n), output),
            Port::new(key(100), input),
        ))
        .unwrap();
    }
    let (declaration, output) = event_source(1);
    spec.add(key(2), declaration).unwrap();
    let extra = EventWire::new(Port::new(key(2), output), Port::new(key(100), input));
    let error = refused(&mut spec, |s| s.connect(extra));
    assert_eq!(
        error,
        EditError::JoinCapacity {
            wire: extra.into(),
            port: PortRef {
                key: key(100),
                kind: PortKind::EventInput,
                position: 0
            },
            events: big + 1,
        }
    );
    assert_eq!(
        error.to_string(),
        "the wire event output 0 of node 2 -> event input 0 of node 100 would make the join at \
         event input port 0 of node 100 hold 1048577 events, at most 1048576 fit"
    );
    // Removing one source makes room again.
    assert!(
        spec.disconnect(EventWire::new(
            Port::new(key(0), output),
            Port::new(key(100), input),
        ))
        .unwrap()
    );
    spec.connect(extra).unwrap();
}

#[test]
fn the_join_ceiling_counts_each_input_port_on_its_own() {
    let mut spec = Spec::new(config());
    let sink = Declaration::new(Latency::ZERO)
        .event_input()
        .event_input()
        .build()
        .unwrap();
    let [first, second] = sink.event_inputs().indices().unwrap();
    spec.add(key(100), sink).unwrap();
    let big = EventCapacity::MAX.get();
    // One source of the whole ceiling into each port: summed over the ports they would pass it.
    for (n, port) in [first, second].into_iter().enumerate() {
        let (declaration, output) = event_source(big);
        spec.add(key(n as u64), declaration).unwrap();
        spec.connect(EventWire::new(
            Port::new(key(n as u64), output),
            Port::new(key(100), port),
        ))
        .unwrap();
    }
    // Each port is full on its own: one more event into either is refused.
    let (declaration, output) = event_source(1);
    spec.add(key(2), declaration).unwrap();
    for port in [first, second] {
        let wire = EventWire::new(Port::new(key(2), output), Port::new(key(100), port));
        assert!(matches!(
            spec.connect(wire),
            Err(EditError::JoinCapacity { events, .. }) if events == big + 1
        ));
    }
}

// Parallel wires between one pair of nodes are counted: the reverse wire stays a cycle until the
// last of them is gone.

/// A node with a mono audio input, two mono audio outputs, an event input and an event output.
fn parallel() -> (
    Declaration,
    AudioInput,
    [AudioOutput; 2],
    EventInput,
    EventOutput,
) {
    let declaration = Declaration::new(Latency::ZERO)
        .audio_input(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .event_input()
        .event_output(EventCapacity::new(4).unwrap())
        .build()
        .unwrap();
    let [input] = declaration.audio_inputs().indices().unwrap();
    let outputs = declaration.audio_outputs().indices().unwrap();
    let [event_input] = declaration.event_inputs().indices().unwrap();
    let [event_output] = declaration.event_outputs().indices().unwrap();
    (declaration, input, outputs, event_input, event_output)
}

#[test]
fn the_reverse_wire_stays_a_cycle_until_the_last_of_the_parallel_wires_is_gone() {
    let (declaration, input, [first, second], event_input, event_output) = parallel();
    let mut spec = Spec::new(config());
    spec.add(key(1), declaration.clone()).unwrap();
    spec.add(key(2), declaration).unwrap();
    let audio = |out, from: u64, to: u64| {
        AudioWire::new(Port::new(key(from), out), Port::new(key(to), input))
    };
    // Two audio wires into one port, and one event wire.
    let (w1, w2) = (audio(first, 1, 2), audio(second, 1, 2));
    let event = EventWire::new(
        Port::new(key(1), event_output),
        Port::new(key(2), event_input),
    );
    spec.connect(w1).unwrap();
    spec.connect(w2).unwrap();
    spec.connect(event).unwrap();
    let back = audio(first, 2, 1);
    assert!(matches!(spec.connect(back), Err(EditError::Cycle(_))));
    assert!(spec.disconnect(w1).unwrap());
    assert!(spec.disconnect(event).unwrap());
    assert_eq!(
        refused(&mut spec, |s| s.connect(back)),
        EditError::Cycle(AnyWire::Audio(back)),
        "one wire from 1 to 2 is left"
    );
    assert!(spec.disconnect(w2).unwrap());
    spec.connect(back).unwrap();
}

#[test]
fn removing_a_node_drops_every_parallel_wire_to_it_at_once() {
    let (declaration, input, [first, second], event_input, event_output) = parallel();
    let mut spec = Spec::new(config());
    spec.add(key(1), declaration.clone()).unwrap();
    spec.add(key(2), declaration.clone()).unwrap();
    for out in [first, second] {
        spec.connect(AudioWire::new(
            Port::new(key(1), out),
            Port::new(key(2), input),
        ))
        .unwrap();
    }
    spec.connect(EventWire::new(
        Port::new(key(1), event_output),
        Port::new(key(2), event_input),
    ))
    .unwrap();
    spec.remove(key(2)).unwrap();
    spec.add(key(2), declaration).unwrap();
    // No wire from 1 to 2 is left, so 2 may feed 1.
    spec.connect(AudioWire::new(
        Port::new(key(2), first),
        Port::new(key(1), input),
    ))
    .unwrap();
}

#[test]
fn ports_and_wires_print_for_a_reader_and_so_do_the_errors_that_name_them() {
    let (mut spec, input, output) = nodes(2);
    let forward = wire(0, output, 1, input);
    assert_eq!(forward.from.to_string(), "audio output 0 of node 0");
    assert_eq!(forward.to.to_string(), "audio input 0 of node 1");
    assert_eq!(
        forward.to_string(),
        "audio output 0 of node 0 -> audio input 0 of node 1"
    );
    assert_eq!(
        AnyWire::from(forward).to_string(),
        "audio output 0 of node 0 -> audio input 0 of node 1"
    );
    spec.connect(forward).unwrap();
    assert_eq!(
        refused(&mut spec, |s| s.connect(forward)).to_string(),
        "the wire audio output 0 of node 0 -> audio input 0 of node 1 is already in the graph"
    );
    assert_eq!(
        refused(&mut spec, |s| s.connect(wire(1, output, 0, input))).to_string(),
        "the wire audio output 0 of node 1 -> audio input 0 of node 0 would close a cycle"
    );
}

// R12: the wires into one port come in the order a join sums them.

#[test]
fn the_wires_into_a_port_come_in_the_order_of_their_source_ports_whatever_the_order_of_connects() {
    let (declaration, input, [first, second], _, _) = parallel();
    let mut spec = Spec::new(config());
    for n in [5, 1, 9, 3] {
        spec.add(key(n), declaration.clone()).unwrap();
    }
    spec.add(key(0), declaration).unwrap();
    let from = |n: u64, out: AudioOutput| Port::new(key(n), out);
    let sources = [
        from(9, first),
        from(3, second),
        from(1, first),
        from(3, first),
        from(5, second),
    ];
    for source in sources {
        spec.connect(AudioWire::new(source, Port::new(key(0), input)))
            .unwrap();
    }
    let port = Port::new(key(0), input);
    let mut expected = sources.to_vec();
    expected.sort();
    assert_eq!(
        spec.audio_wires_into(port)
            .map(|w| w.from)
            .collect::<Vec<_>>(),
        expected
    );
    assert!(spec.audio_wires_into(port).all(|w| w.to == port));
    // Removing a wire and removing a node take their wires out of the index.
    spec.disconnect(AudioWire::new(from(3, first), port))
        .unwrap();
    spec.remove(key(9)).unwrap();
    assert_eq!(
        spec.audio_wires_into(port)
            .map(|w| w.from)
            .collect::<Vec<_>>(),
        [from(1, first), from(3, second), from(5, second)]
    );
    // A port with no wire, and a port of a node that is not there, have none.
    assert_eq!(spec.audio_wires_into(Port::new(key(1), input)).count(), 0);
    assert_eq!(spec.audio_wires_into(Port::new(key(77), input)).count(), 0);
}

#[test]
fn the_event_wires_into_a_port_come_in_the_order_of_their_source_ports() {
    let (declaration, _, _, event_input, event_output) = parallel();
    let mut spec = Spec::new(config());
    for n in 0..4 {
        spec.add(key(n), declaration.clone()).unwrap();
    }
    for n in [2, 1, 3] {
        spec.connect(EventWire::new(
            Port::new(key(n), event_output),
            Port::new(key(0), event_input),
        ))
        .unwrap();
    }
    let port = Port::new(key(0), event_input);
    assert_eq!(
        spec.event_wires_into(port)
            .map(|w| w.from.key.get())
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
    spec.remove(key(2)).unwrap();
    assert_eq!(
        spec.event_wires_into(port)
            .map(|w| w.from.key.get())
            .collect::<Vec<_>>(),
        [1, 3]
    );
}

#[test]
fn keys_merge_the_nodes_and_the_outputs_in_key_order() {
    let (mut spec, _, _) = nodes(0);
    for (n, is_output) in [(30, false), (10, true), (20, false), (5, true), (40, true)] {
        if is_output {
            spec.add_output(key(n), ChannelMap::MONO).unwrap();
        } else {
            spec.add(key(n), pass(ChannelMap::MONO).0).unwrap();
        }
    }
    assert_eq!(
        spec.keys().map(NodeKey::get).collect::<Vec<_>>(),
        [5, 10, 20, 30, 40]
    );
    spec.remove(key(20)).unwrap();
    assert_eq!(
        spec.keys().map(NodeKey::get).collect::<Vec<_>>(),
        [5, 10, 30, 40]
    );
    assert_eq!(Spec::new(config()).keys().count(), 0);
}
