//! The edits of a `Topology` and their errors: a refused edit leaves the `Topology` equal.

use crate::fixture::pass;
use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_graph_node::{
    AudioInput, AudioOutput, AudioSource, Declaration, EventInput, EventOutput, FixedRate, PortKind,
};
use tutti_graph_spec::{EditError, NodeKey, Port, Topology, Wire};
use tutti_units::Latency;

fn key(n: u64) -> NodeKey {
    NodeKey::new(n)
}

/// A graph of `count` pass-through stereo nodes keyed `0..count`, unwired.
fn nodes(count: u64) -> (Topology, AudioInput, AudioOutput) {
    let mut topology = crate::fixture::new_graph();
    let (_, input, output) = pass(ChannelMap::STEREO);
    for n in 0..count {
        topology
            .add_node(key(n), pass(ChannelMap::STEREO).0)
            .unwrap();
    }
    (topology, input, output)
}

fn wire(from: u64, out: AudioOutput, to: u64, input: AudioInput) -> Wire {
    Wire::audio(Port::new(key(from), out), Port::new(key(to), input))
}

/// Applies `edit`, asserts the error and that the graph is equal afterwards.
fn refused<T: std::fmt::Debug>(
    topology: &mut Topology,
    edit: impl FnOnce(&mut Topology) -> Result<T, EditError>,
) -> EditError {
    let before = topology.clone();
    let error = edit(topology).unwrap_err();
    assert_eq!(*topology, before, "a refused edit changed the graph");
    error
}

#[test]
fn a_duplicate_node_is_refused_across_nodes_and_outputs() {
    let (mut topology, ..) = nodes(1);
    topology.add_output(key(10), ChannelMap::MONO).unwrap();
    let node = pass(ChannelMap::STEREO).0;
    assert_eq!(
        refused(&mut topology, |s| s.add_node(key(0), node.clone())),
        EditError::DuplicateNode(key(0))
    );
    assert_eq!(
        refused(&mut topology, |s| s.add_node(key(10), node.clone())),
        EditError::DuplicateNode(key(10))
    );
    assert_eq!(
        refused(&mut topology, |s| s.add_output(key(0), ChannelMap::MONO)),
        EditError::DuplicateNode(key(0))
    );
    assert_eq!(
        refused(&mut topology, |s| s.add_output(key(10), ChannelMap::MONO)),
        EditError::DuplicateNode(key(10))
    );
}

#[test]
fn an_output_takes_wires_like_a_node_and_there_may_be_several() {
    let (mut topology, input, output) = nodes(1);
    let mono = topology.add_output(key(10), ChannelMap::STEREO).unwrap();
    let other = topology.add_output(key(11), ChannelMap::STEREO).unwrap();
    let discrete = topology
        .add_output(key(12), ChannelMap::Discrete(ChannelCount::from(3)))
        .unwrap();
    assert_eq!(mono.node, key(10));
    topology
        .connect(Wire::audio(Port::new(key(0), output), mono))
        .unwrap();
    topology
        .connect(Wire::audio(Port::new(key(0), output), other))
        .unwrap();
    assert_eq!(topology.wires().count(), 2);
    assert_eq!(
        topology.outputs().map(|(k, _)| k).collect::<Vec<_>>(),
        [key(10), key(11), key(12)]
    );
    assert!(topology.is_output(key(12)));
    assert!(!topology.is_output(key(0)));
    // The output's one port has the map it was added with.
    assert_eq!(
        topology
            .declaration(key(12))
            .unwrap()
            .audio_inputs()
            .get(discrete.index),
        Some(&ChannelMap::Discrete(ChannelCount::from(3)))
    );
    let _ = input;
}

#[test]
fn connect_refuses_a_missing_node_then_a_missing_port() {
    let (mut topology, input, output) = nodes(2);
    let out = topology.add_output(key(10), ChannelMap::STEREO).unwrap();
    assert_eq!(
        refused(&mut topology, |s| s.connect(wire(7, output, 0, input))),
        EditError::UnknownNode(key(7))
    );
    assert_eq!(
        refused(&mut topology, |s| s.connect(wire(0, output, 7, input))),
        EditError::UnknownNode(key(7))
    );
    // A wide node whose second port indices are out of range for a pass-through node.
    let wide = Declaration::new(Latency::ZERO)
        .audio_output(ChannelMap::STEREO)
        .audio_output(ChannelMap::STEREO)
        .audio_input(ChannelMap::STEREO)
        .audio_input(ChannelMap::STEREO)
        .event_output(FixedRate::new(4).unwrap())
        .build()
        .unwrap();
    let [_, second_out] = wide.audio_outputs().indices().unwrap();
    let [_, second_in] = wide.audio_inputs().indices().unwrap();
    let [event_out] = wide.event_outputs().indices().unwrap();
    topology.add_node(key(3), wide).unwrap();
    assert_eq!(
        refused(&mut topology, |s| s.connect(wire(0, second_out, 1, input))),
        EditError::UnknownPort {
            node: key(0),
            port_kind: PortKind::AudioOutput,
            position: 1,
            port_count: 1
        }
    );
    assert_eq!(
        refused(&mut topology, |s| s.connect(wire(0, output, 1, second_in))),
        EditError::UnknownPort {
            node: key(1),
            port_kind: PortKind::AudioInput,
            position: 1,
            port_count: 1
        }
    );
    // An output has no output port: a wire from it names a port past zero.
    assert_eq!(
        refused(&mut topology, |s| s
            .connect(Wire::audio(Port::new(out.node, output), out))),
        EditError::UnknownPort {
            node: key(10),
            port_kind: PortKind::AudioOutput,
            position: 0,
            port_count: 0
        }
    );
    // An event wire onto a node with no event input.
    let event_wire = Wire::event(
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
        refused(&mut topology, |s| s.connect(event_wire)),
        EditError::UnknownPort {
            node: key(0),
            port_kind: PortKind::EventInput,
            position: 0,
            port_count: 0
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
            let mut topology = crate::fixture::new_graph();
            let (a, _, a_out) = pass(*from);
            let (b, b_in, _) = pass(*to);
            topology.add_node(key(1), a).unwrap();
            topology.add_node(key(2), b).unwrap();
            let w = wire(1, a_out, 2, b_in);
            if i == j {
                topology.connect(w).unwrap();
                assert_eq!(topology.wires().count(), 1);
            } else {
                assert_eq!(
                    refused(&mut topology, |s| s.connect(w)),
                    EditError::ChannelMismatch {
                        from: Box::new(*from),
                        to: Box::new(*to),
                    },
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
    let (mut topology, input, output) = nodes(2);
    topology.connect(wire(0, output, 1, input)).unwrap();
    assert_eq!(topology.nodes().count(), 2);
    assert_eq!(topology.outputs().count(), 0);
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
    let mut topology = crate::fixture::new_graph();
    topology.add_node(key(1), two.clone()).unwrap();
    topology.add_node(key(2), two).unwrap();
    let first = wire(1, o0, 2, i0);
    topology.connect(first).unwrap();
    assert_eq!(
        refused(&mut topology, |s| s.connect(first)),
        EditError::DuplicateWire(first)
    );
    topology.connect(wire(1, o1, 2, i1)).unwrap();
    topology.connect(wire(1, o0, 2, i1)).unwrap();
    assert_eq!(topology.wires().count(), 3);
}

#[test]
fn a_cycle_is_refused_and_the_spec_is_unchanged() {
    for length in [1_u64, 2, 3, 50] {
        let (mut topology, input, output) = nodes(length);
        for n in 0..length - 1 {
            topology.connect(wire(n, output, n + 1, input)).unwrap();
        }
        let closing = wire(length - 1, output, 0, input);
        assert_eq!(
            refused(&mut topology, |s| s.connect(closing)),
            EditError::Cycle(closing),
            "a cycle through {length} nodes"
        );
    }
}

#[test]
fn a_wire_from_a_node_to_itself_is_a_cycle() {
    let (mut topology, input, output) = nodes(1);
    let own = wire(0, output, 0, input);
    assert_eq!(
        refused(&mut topology, |s| s.connect(own)),
        EditError::Cycle(own)
    );
}

#[test]
fn an_event_wire_closes_a_cycle_with_wires() {
    let both = Declaration::new(Latency::ZERO)
        .audio_input(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .event_input()
        .event_output(FixedRate::new(4).unwrap())
        .build()
        .unwrap();
    let [input] = both.audio_inputs().indices().unwrap();
    let [output] = both.audio_outputs().indices().unwrap();
    let [e_in] = both.event_inputs().indices().unwrap();
    let [e_out] = both.event_outputs().indices().unwrap();
    let mut topology = crate::fixture::new_graph();
    topology.add_node(key(1), both.clone()).unwrap();
    topology.add_node(key(2), both).unwrap();
    topology.connect(wire(1, output, 2, input)).unwrap();
    let back = Wire::event(Port::new(key(2), e_out), Port::new(key(1), e_in));
    assert_eq!(
        refused(&mut topology, |s| s.connect(back)),
        EditError::Cycle(back)
    );
}

#[test]
fn disconnect_reports_and_reopens_the_reverse_wire() {
    let (mut topology, input, output) = nodes(2);
    let forward = wire(0, output, 1, input);
    let backward = wire(1, output, 0, input);
    topology.connect(forward).unwrap();
    assert!(matches!(
        topology.connect(backward),
        Err(EditError::Cycle(_))
    ));
    assert!(topology.disconnect(forward).unwrap());
    assert!(!topology.disconnect(forward).unwrap());
    topology.connect(backward).unwrap();
}

#[test]
fn disconnect_names_a_missing_node_then_a_missing_port_and_changes_nothing() {
    let (mut topology, input, output) = nodes(2);
    let out = topology.add_output(key(10), ChannelMap::STEREO).unwrap();
    topology.connect(wire(0, output, 1, input)).unwrap();
    assert_eq!(
        refused(&mut topology, |s| s.disconnect(wire(7, output, 1, input))),
        EditError::UnknownNode(key(7))
    );
    assert_eq!(
        refused(&mut topology, |s| s.disconnect(wire(0, output, 7, input))),
        EditError::UnknownNode(key(7))
    );
    // A node that was removed is a missing node, though the wire was once in the graph.
    let mut removed = topology.clone();
    removed.remove(key(1)).unwrap();
    assert_eq!(
        refused(&mut removed, |s| s.disconnect(wire(0, output, 1, input))),
        EditError::UnknownNode(key(1))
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
    topology.add_node(key(3), wide).unwrap();
    assert_eq!(
        refused(&mut topology, |s| s
            .disconnect(wire(0, second_out, 1, input))),
        EditError::UnknownPort {
            node: key(0),
            port_kind: PortKind::AudioOutput,
            position: 1,
            port_count: 1
        }
    );
    assert_eq!(
        refused(&mut topology, |s| s
            .disconnect(wire(0, output, 1, second_in))),
        EditError::UnknownPort {
            node: key(1),
            port_kind: PortKind::AudioInput,
            position: 1,
            port_count: 1
        }
    );
    // An output has no output port.
    assert_eq!(
        refused(&mut topology, |s| s
            .disconnect(Wire::audio(Port::new(out.node, output), out))),
        EditError::UnknownPort {
            node: key(10),
            port_kind: PortKind::AudioOutput,
            position: 0,
            port_count: 0
        }
    );
    // A wire between ports that exist and is not in the graph is `Ok(false)`, and the wire that is
    // there stays.
    assert!(!topology.disconnect(wire(1, output, 0, input)).unwrap());
    assert!(topology.contains_wire(wire(0, output, 1, input)));
}

#[test]
fn remove_drops_the_node_and_its_wires_and_reopens_what_they_blocked() {
    let (mut topology, input, output) = nodes(3);
    topology.connect(wire(0, output, 1, input)).unwrap();
    topology.connect(wire(1, output, 2, input)).unwrap();
    assert!(matches!(
        topology.connect(wire(2, output, 0, input)),
        Err(EditError::Cycle(_))
    ));
    topology.remove(key(1)).unwrap();
    assert_eq!(topology.wires().count(), 0);
    assert!(topology.declaration(key(1)).is_none());
    // With the middle node gone nothing links 0 to 2, so the wire the cycle blocked is fine.
    topology.connect(wire(2, output, 0, input)).unwrap();
    assert_eq!(
        refused(&mut topology, |s| s.remove(key(1))),
        EditError::UnknownNode(key(1))
    );
}

#[test]
fn removing_an_output_removes_its_wires() {
    let (mut topology, _, output) = nodes(1);
    let out = topology.add_output(key(10), ChannelMap::STEREO).unwrap();
    topology
        .connect(Wire::audio(Port::new(key(0), output), out))
        .unwrap();
    topology.remove(key(10)).unwrap();
    assert_eq!(topology.wires().count(), 0);
    assert_eq!(topology.outputs().count(), 0);
    assert_eq!(topology.nodes().count(), 1);
}

#[test]
fn the_order_of_keys_is_numeric_whatever_the_order_of_adds() {
    for order in [[10, 9, 100], [100, 10, 9], [9, 100, 10]] {
        let mut topology = crate::fixture::new_graph();
        for n in order {
            topology.add_node(key(n), pass(ChannelMap::MONO).0).unwrap();
        }
        assert_eq!(
            topology.nodes().map(|(k, _)| k.get()).collect::<Vec<_>>(),
            [9, 10, 100]
        );
    }
}

#[test]
fn a_spec_is_a_value_of_its_structure_not_of_the_order_of_its_edits() {
    let (_, input, output) = nodes(0);
    let build = |order: &[usize]| {
        let mut topology = crate::fixture::new_graph();
        for n in 0..3 {
            topology
                .add_node(key(n), pass(ChannelMap::STEREO).0)
                .unwrap();
        }
        let wires = [
            wire(0, output, 1, input),
            wire(1, output, 2, input),
            wire(0, output, 2, input),
        ];
        for &i in order {
            topology.connect(wires[i]).unwrap();
        }
        topology
    };
    let reference = build(&[0, 1, 2]);
    assert_eq!(build(&[2, 1, 0]), reference);
    assert_eq!(build(&[1, 0, 2]), reference);
    // Connect-then-disconnect leaves no trace.
    let mut topology = build(&[0, 1, 2]);
    assert!(topology.disconnect(wire(0, output, 2, input)).unwrap());
    assert_ne!(topology, reference);
    topology.connect(wire(0, output, 2, input)).unwrap();
    assert_eq!(topology, reference);
}

// The sum at an event input port has no ceiling of its own: its size is a count of slots.

/// A node with one event output of `capacity` events.
fn event_source(capacity: u32) -> (Declaration, tutti_graph_node::EventOutput) {
    let declaration = Declaration::new(Latency::ZERO)
        .event_output(FixedRate::new(capacity).unwrap())
        .build()
        .unwrap();
    let [output] = declaration.event_outputs().indices().unwrap();
    (declaration, output)
}

#[test]
fn a_sum_of_event_wires_past_the_capacity_of_one_output_is_accepted() {
    let mut topology = crate::fixture::new_graph();
    let sink = Declaration::new(Latency::ZERO)
        .event_input()
        .event_input()
        .build()
        .unwrap();
    let [first, second] = sink.event_inputs().indices().unwrap();
    topology.add_node(key(100), sink).unwrap();
    let big = FixedRate::MAX.get();
    // Three sources of the largest capacity into one port, and two into the other: the sums are plain slot counts.
    for n in 0..3u64 {
        let (declaration, output) = event_source(big);
        topology.add_node(key(n), declaration).unwrap();
        for port in [first, second].into_iter().take(if n < 2 { 2 } else { 1 }) {
            topology
                .connect(Wire::event(
                    Port::new(key(n), output),
                    Port::new(key(100), port),
                ))
                .unwrap();
        }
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
        .event_output(FixedRate::new(4).unwrap())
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
    let mut topology = crate::fixture::new_graph();
    topology.add_node(key(1), declaration.clone()).unwrap();
    topology.add_node(key(2), declaration).unwrap();
    let audio =
        |out, from: u64, to: u64| Wire::audio(Port::new(key(from), out), Port::new(key(to), input));
    // Two audio wires into one port, and one event wire.
    let (w1, w2) = (audio(first, 1, 2), audio(second, 1, 2));
    let event = Wire::event(
        Port::new(key(1), event_output),
        Port::new(key(2), event_input),
    );
    topology.connect(w1).unwrap();
    topology.connect(w2).unwrap();
    topology.connect(event).unwrap();
    let back = audio(first, 2, 1);
    assert!(matches!(topology.connect(back), Err(EditError::Cycle(_))));
    assert!(topology.disconnect(w1).unwrap());
    assert!(topology.disconnect(event).unwrap());
    assert_eq!(
        refused(&mut topology, |s| s.connect(back)),
        EditError::Cycle(back),
        "one wire from 1 to 2 is left"
    );
    assert!(topology.disconnect(w2).unwrap());
    topology.connect(back).unwrap();
}

#[test]
fn removing_a_node_drops_every_parallel_wire_to_it_at_once() {
    let (declaration, input, [first, second], event_input, event_output) = parallel();
    let mut topology = crate::fixture::new_graph();
    topology.add_node(key(1), declaration.clone()).unwrap();
    topology.add_node(key(2), declaration.clone()).unwrap();
    for out in [first, second] {
        topology
            .connect(Wire::audio(
                Port::new(key(1), out),
                Port::new(key(2), input),
            ))
            .unwrap();
    }
    topology
        .connect(Wire::event(
            Port::new(key(1), event_output),
            Port::new(key(2), event_input),
        ))
        .unwrap();
    topology.remove(key(2)).unwrap();
    topology.add_node(key(2), declaration).unwrap();
    // No wire from 1 to 2 is left, so 2 may feed 1.
    topology
        .connect(Wire::audio(
            Port::new(key(2), first),
            Port::new(key(1), input),
        ))
        .unwrap();
}

#[test]
fn ports_and_wires_print_for_a_reader_and_so_do_the_errors_that_name_them() {
    let (mut topology, input, output) = nodes(2);
    let forward = wire(0, output, 1, input);
    let Wire::Audio { from, to } = forward else {
        unreachable!("an audio wire");
    };
    assert_eq!(from.to_string(), "audio output 0 of node 0");
    assert_eq!(to.to_string(), "audio input 0 of node 1");
    assert_eq!(
        forward.to_string(),
        "audio output 0 of node 0 -> audio input 0 of node 1"
    );
    topology.connect(forward).unwrap();
    assert_eq!(
        refused(&mut topology, |s| s.connect(forward)).to_string(),
        "the wire audio output 0 of node 0 -> audio input 0 of node 1 is already in the graph"
    );
    assert_eq!(
        refused(&mut topology, |s| s.connect(wire(1, output, 0, input))).to_string(),
        "the wire audio output 0 of node 1 -> audio input 0 of node 0 would close a cycle"
    );
}

// R12: the wires into one port come in the order a sum takes them.

#[test]
fn the_wires_into_a_port_come_in_the_order_of_their_source_ports_whatever_the_order_of_connects() {
    let (declaration, input, [first, second], _, _) = parallel();
    let mut topology = crate::fixture::new_graph();
    for n in [5, 1, 9, 3] {
        topology.add_node(key(n), declaration.clone()).unwrap();
    }
    topology.add_node(key(0), declaration).unwrap();
    let from = |n: u64, out: AudioOutput| Port::new(key(n), out);
    let sources = [
        from(9, first),
        from(3, second),
        from(1, first),
        from(3, first),
        from(5, second),
    ];
    for source in sources {
        topology
            .connect(Wire::audio(source, Port::new(key(0), input)))
            .unwrap();
    }
    let port = Port::new(key(0), input);
    let mut expected = sources.to_vec();
    expected.sort();
    let expected: Vec<Port<AudioSource>> = expected.into_iter().map(Port::end).collect();
    assert_eq!(topology.audio_sources(port).collect::<Vec<_>>(), expected);
    // Removing a wire and removing a node take their wires out of the index.
    topology
        .disconnect(Wire::audio(from(3, first), port))
        .unwrap();
    topology.remove(key(9)).unwrap();
    assert_eq!(
        topology.audio_sources(port).collect::<Vec<_>>(),
        [from(1, first), from(3, second), from(5, second)].map(Port::end)
    );
    // A port with no wire, and a port of a node that is not there, have none.
    assert_eq!(topology.audio_sources(Port::new(key(1), input)).count(), 0);
    assert_eq!(topology.audio_sources(Port::new(key(77), input)).count(), 0);
}

#[test]
fn the_event_wires_into_a_port_come_in_the_order_of_their_source_ports() {
    let (declaration, _, _, event_input, event_output) = parallel();
    let mut topology = crate::fixture::new_graph();
    for n in 0..4 {
        topology.add_node(key(n), declaration.clone()).unwrap();
    }
    for n in [2, 1, 3] {
        topology
            .connect(Wire::event(
                Port::new(key(n), event_output),
                Port::new(key(0), event_input),
            ))
            .unwrap();
    }
    let port = Port::new(key(0), event_input);
    assert_eq!(
        topology
            .event_sources(port)
            .map(|from| from.node.get())
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
    topology.remove(key(2)).unwrap();
    assert_eq!(
        topology
            .event_sources(port)
            .map(|from| from.node.get())
            .collect::<Vec<_>>(),
        [1, 3]
    );
}

#[test]
fn node_keys_merge_the_nodes_and_the_outputs_in_key_order() {
    let (mut topology, _, _) = nodes(0);
    for (n, is_output) in [(30, false), (10, true), (20, false), (5, true), (40, true)] {
        if is_output {
            topology.add_output(key(n), ChannelMap::MONO).unwrap();
        } else {
            topology.add_node(key(n), pass(ChannelMap::MONO).0).unwrap();
        }
    }
    assert_eq!(
        topology.node_keys().map(NodeKey::get).collect::<Vec<_>>(),
        [5, 10, 20, 30, 40]
    );
    topology.remove(key(20)).unwrap();
    assert_eq!(
        topology.node_keys().map(NodeKey::get).collect::<Vec<_>>(),
        [5, 10, 30, 40]
    );
    assert_eq!(crate::fixture::new_graph().node_keys().count(), 0);
}

#[test]
fn an_output_has_one_audio_input_and_no_other_port_and_takes_no_event_wire() {
    let (mut topology, ports) = crate::fixture::diamond_graph();
    let (_, declaration) = topology.outputs().next().unwrap();
    assert_eq!(declaration.audio_inputs().len(), 1);
    assert_eq!(declaration.audio_outputs().len(), 0);
    assert_eq!(declaration.event_inputs().len(), 0);
    assert_eq!(declaration.event_outputs().len(), 0);
    assert_eq!(declaration.latency().get().get(), 0);
    // An event wire into the output names a port it does not have.
    let event = Wire::event(
        Port::new(crate::fixture::S, ports.s_events),
        Port::new(crate::fixture::OUT, ports.m_events),
    );
    assert!(matches!(
        topology.connect(event),
        Err(EditError::UnknownPort {
            port_kind: tutti_graph_node::PortKind::EventInput,
            ..
        })
    ));
}
