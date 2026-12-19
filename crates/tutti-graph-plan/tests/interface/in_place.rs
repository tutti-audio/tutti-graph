//! In-place ports: a port changes its input itself when nothing else needs it, and a copy otherwise.

use crate::support::{Rng, new_graph};
use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_graph_node::{
    AudioSink, AudioSource, Declaration, EventSink, EventSource, FixedRate, RelativeRate,
};
use tutti_graph_plan::{Strategy, Weights, compile, draft};
use tutti_graph_spec::{Input, NodeKey, Operation, Plan, Port, Topology, Wire};
use tutti_units::{Latency, Samples};

/// The sources and sinks of one node of a random graph.
struct Ends {
    audio_sources: Vec<AudioSource>,
    audio_sinks: Vec<AudioSink>,
    event_sources: Vec<EventSource>,
    event_sinks: Vec<EventSink>,
}

/// A node of one of three shapes: plain ports, in-place ports, or both; mono audio.
fn node(rng: &mut Rng) -> (Declaration, Ends) {
    let latency = if rng.below(3) == 0 {
        1 + rng.below(100) as usize
    } else {
        0
    };
    let shape = rng.below(3);
    let mut builder = Declaration::new(Latency::new(Samples::new(latency)).unwrap());
    if shape != 1 {
        builder = builder
            .audio_input(ChannelMap::MONO)
            .audio_output(ChannelMap::MONO)
            .event_input();
    }
    if shape != 0 {
        builder = builder
            .audio_mut(ChannelMap::MONO)
            .event_mut(FixedRate::new(rng.below(3) as u32).unwrap());
    }
    if shape != 1 {
        // A plain event output: fixed, or one event for each event in plus a constant.
        let first_input = builder
            .clone()
            .build()
            .unwrap()
            .event_inputs()
            .indices::<1>()
            .unwrap()[0];
        builder = if rng.below(2) == 0 {
            builder.event_output(FixedRate::new(1 + rng.below(4) as u32).unwrap())
        } else {
            builder.event_output(
                RelativeRate::new(FixedRate::new(rng.below(3) as u32).unwrap())
                    .plus(first_input, 1),
            )
        };
    }
    let declaration = builder.build().unwrap();
    let ends = Ends {
        audio_sources: declaration
            .audio_outputs()
            .iter()
            .map(|(port, _)| AudioSource::from(port))
            .chain(
                declaration
                    .audio_muts()
                    .iter()
                    .map(|(port, _)| AudioSource::from(port)),
            )
            .collect(),
        audio_sinks: declaration
            .audio_inputs()
            .iter()
            .map(|(port, _)| AudioSink::from(port))
            .chain(
                declaration
                    .audio_muts()
                    .iter()
                    .map(|(port, _)| AudioSink::from(port)),
            )
            .collect(),
        event_sources: declaration
            .event_outputs()
            .iter()
            .map(|(port, _)| EventSource::from(port))
            .chain(
                declaration
                    .event_muts()
                    .iter()
                    .map(|(port, _)| EventSource::from(port)),
            )
            .collect(),
        event_sinks: declaration
            .event_inputs()
            .iter()
            .map(|(port, ())| EventSink::from(port))
            .chain(
                declaration
                    .event_muts()
                    .iter()
                    .map(|(port, _)| EventSink::from(port)),
            )
            .collect(),
    };
    (declaration, ends)
}

/// A seeded random graph of `nodes` nodes (keys 1..) with plain and in-place ports, each sink wired
/// from up to three earlier sources, and `outputs` outputs (keys 1000..).
fn in_place_graph(seed: u64, nodes: u64, outputs: u64) -> Topology {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut topology = new_graph();
    let mut all: Vec<Ends> = Vec::new();
    for key in 1..=nodes {
        let (declaration, ends) = node(&mut rng);
        topology.add_node(NodeKey::new(key), declaration).unwrap();
        if key > 1 {
            for &sink in &ends.audio_sinks {
                for _ in 0..rng.below(4) {
                    let from = 1 + rng.below(key - 1);
                    let sources = &all[from as usize - 1].audio_sources;
                    let source = sources[rng.below(sources.len() as u64) as usize];
                    let _ = topology.connect(Wire::audio(
                        Port::new(NodeKey::new(from), source),
                        Port::new(NodeKey::new(key), sink),
                    ));
                }
            }
            for &sink in &ends.event_sinks {
                for _ in 0..rng.below(3) {
                    let from = 1 + rng.below(key - 1);
                    let sources = &all[from as usize - 1].event_sources;
                    let source = sources[rng.below(sources.len() as u64) as usize];
                    let _ = topology.connect(Wire::event(
                        Port::new(NodeKey::new(from), source),
                        Port::new(NodeKey::new(key), sink),
                    ));
                }
            }
        }
        all.push(ends);
    }
    for o in 0..outputs {
        let input = topology
            .add_output(NodeKey::new(1000 + o), ChannelMap::MONO)
            .unwrap();
        for _ in 0..rng.below(3) {
            let from = 1 + rng.below(nodes);
            let sources = &all[from as usize - 1].audio_sources;
            let source = sources[rng.below(sources.len() as u64) as usize];
            let _ = topology.connect(Wire::audio(Port::new(NodeKey::new(from), source), input));
        }
    }
    topology
}

/// `(changed, copied)`: the in-place ports of `plan` that change their input itself, and those that
/// change a copy.
fn in_place_counts(plan: &Plan) -> (usize, usize) {
    let mut copies = std::collections::BTreeSet::new();
    let mut ports = Vec::new();
    for (_, operation) in plan.draft().tasks.operations() {
        match operation {
            Operation::DuplicateAudio(copy) => {
                copies.insert((0, copy.output.get()));
            }
            Operation::DuplicateEvents(copy) => {
                copies.insert((1, copy.output.get()));
            }
            Operation::Process(process) => {
                ports.extend(
                    process
                        .audio
                        .in_place
                        .iter()
                        .map(|port| (0, port.input.get())),
                );
                ports.extend(
                    process
                        .events
                        .in_place
                        .iter()
                        .map(|port| (1, port.input.get())),
                );
            }
            _ => {}
        }
    }
    let copied = ports.iter().filter(|port| copies.contains(port)).count();
    (ports.len() - copied, copied)
}

#[test]
fn every_random_graph_with_in_place_ports_compiles_to_a_plan_that_changes_and_copies() {
    let (mut changed, mut copied) = (0, 0);
    for seed in 1..=300u64 {
        let topology = in_place_graph(seed, 3 + seed % 30, 1 + seed % 3);
        compile(
            &topology,
            &tutti_graph_spec::RateFloors::new(),
            &Weights::default(),
            &Strategy::baseline(),
        )
        .unwrap_or_else(|error| panic!("baseline, seed {seed}: {error}"));
        let plan = compile(
            &topology,
            &tutti_graph_spec::RateFloors::new(),
            &Weights::default(),
            &Strategy::default(),
        )
        .unwrap_or_else(|error| panic!("seed {seed}: {error}"));
        let (c, d) = in_place_counts(&plan);
        changed += c;
        copied += d;
        assert_eq!(
            plan.draft(),
            &draft(
                &topology,
                &tutti_graph_spec::RateFloors::new(),
                &Weights::default(),
                &Strategy::default()
            )
            .unwrap(),
            "seed {seed}: the compiler is deterministic"
        );
    }
    // Both paths are taken many times: the property is not about one of them.
    assert!(
        changed > 300 && copied > 300,
        "{changed} changed in place, {copied} copied"
    );
}

/// `S` (a mono source) wired into the in-place port of `N`, and `extra` more wires from `S`.
fn source_into_changer(extra: impl FnOnce(&mut Topology, Port<AudioSource>)) -> Plan {
    let source = Declaration::new(Latency::ZERO)
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [out] = source.audio_outputs().indices().unwrap();
    let changer = Declaration::new(Latency::ZERO)
        .audio_mut(ChannelMap::MONO)
        .build()
        .unwrap();
    let [both] = changer.audio_muts().indices().unwrap();
    let mut topology = new_graph();
    topology.add_node(NodeKey::new(1), source).unwrap();
    topology.add_node(NodeKey::new(2), changer).unwrap();
    let from = Port::new(NodeKey::new(1), AudioSource::from(out));
    topology
        .connect(Wire::audio(from, Port::new(NodeKey::new(2), both)))
        .unwrap();
    extra(&mut topology, from);
    compile(
        &topology,
        &tutti_graph_spec::RateFloors::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap()
}

#[test]
fn a_port_that_is_its_inputs_only_reader_changes_it_and_shares_its_place() {
    let plan = source_into_changer(|_, _| {});
    assert_eq!(in_place_counts(&plan), (1, 0));
    // The source's value and the changed value are one buffer: one plane in all.
    assert_eq!(plan.draft().storage.audio.len, 1);
}

#[test]
fn a_port_whose_input_another_node_or_an_output_reads_changes_a_copy() {
    let read_elsewhere = source_into_changer(|topology, from| {
        let reader = Declaration::new(Latency::ZERO)
            .audio_input(ChannelMap::MONO)
            .build()
            .unwrap();
        let [input] = reader.audio_inputs().indices().unwrap();
        topology.add_node(NodeKey::new(3), reader).unwrap();
        topology
            .connect(Wire::audio(from, Port::new(NodeKey::new(3), input)))
            .unwrap();
    });
    assert_eq!(in_place_counts(&read_elsewhere), (0, 1));
    let read_by_output = source_into_changer(|topology, from| {
        let input = topology
            .add_output(NodeKey::new(3), ChannelMap::MONO)
            .unwrap();
        topology.connect(Wire::audio(from, input)).unwrap();
    });
    assert_eq!(in_place_counts(&read_by_output), (0, 1));
}

#[test]
fn a_port_with_no_wire_changes_a_copy_of_silence() {
    let changer = Declaration::new(Latency::ZERO)
        .audio_mut(ChannelMap::STEREO)
        .event_mut(FixedRate::new(3).unwrap())
        .build()
        .unwrap();
    let mut topology = new_graph();
    topology.add_node(NodeKey::new(1), changer).unwrap();
    let plan = compile(
        &topology,
        &tutti_graph_spec::RateFloors::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    let copied: Vec<_> = plan
        .draft()
        .tasks
        .operations()
        .filter_map(|(_, operation)| match operation {
            Operation::DuplicateAudio(copy) => Some(format!("{:?}", copy.input)),
            Operation::DuplicateEvents(copy) => Some(format!("{:?}", copy.input)),
            _ => None,
        })
        .collect();
    assert_eq!(
        copied,
        [
            format!(
                "{:?}",
                Input::<tutti_graph_spec::AudioSignal>::Silence(ChannelCount::STEREO)
            ),
            format!("{:?}", Input::<tutti_graph_spec::EventSignal>::Silence(())),
        ]
    );
    assert_eq!(plan.silence_width(), ChannelCount::STEREO);
}
