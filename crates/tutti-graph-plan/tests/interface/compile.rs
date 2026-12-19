//! The compiler over the model's diamond and seeded random graphs: every draft it makes is a plan.

use crate::support::{Rng, diamond, random_graph};
use tutti_graph_node::Rate;
use tutti_graph_plan::{Strategy, Weights, compile, draft};
use tutti_graph_spec::{AudioLineSource, Operation, Plan};

#[test]
fn the_diamond_compiles_to_the_numbers_of_the_model() {
    let topology = diamond();
    let plan = compile(
        &topology,
        &tutti_graph_spec::RateFloors::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    let draft = plan.draft();
    // Four tasks, whose sources are S, A, B, M, and the edges of the diamond: S to A and B, A and B to M.
    let sources: Vec<u64> = draft
        .tasks
        .tasks()
        .map(|(_, task)| task.head.get())
        .collect();
    assert_eq!(sources, [1, 2, 3, 4]);
    let successors: Vec<Vec<u32>> = (0..4)
        .map(|task| {
            draft
                .tasks
                .successors(tutti_graph_spec::TaskId::new(task))
                .iter()
                .map(|t| t.get())
                .collect()
        })
        .collect();
    assert_eq!(successors, [vec![1, 2], vec![3], vec![3], vec![]]);
    assert_eq!(draft.tasks.in_degrees(), [0, 1, 1, 2]);
    // Seven operations: four Process, two taps and one sum.
    let (mut processes, mut taps, mut sums) = (0, 0, 0);
    for (_, operation) in draft.tasks.operations() {
        match operation {
            Operation::Process(_) => processes += 1,
            Operation::DelayAudio(_) | Operation::DelayEvents(_) => taps += 1,
            Operation::SumAudio(_) | Operation::SumEvents(_) => sums += 1,
            Operation::DuplicateAudio(_) | Operation::DuplicateEvents(_) => {
                unreachable!("no in-place port")
            }
        }
    }
    assert_eq!((processes, taps, sums), (4, 2, 1));
    // The line of A's output is 192 frames and 2 wide, the line of S's events 256 frames, of the rate of S, 16 events.
    let audio: Vec<_> = plan
        .audio_lines()
        .iter()
        .map(|l| (l.length.get(), l.size.count()))
        .collect();
    let events: Vec<_> = plan
        .event_lines()
        .iter()
        .map(|l| (l.length.get(), l.size))
        .collect();
    assert_eq!(
        (audio, events),
        (vec![(192, 2)], vec![(256, Rate::new(16))])
    );
    assert!(matches!(
        plan.audio_lines().iter().next().unwrap().source,
        AudioLineSource::Source(_)
    ));
    // Six stereo values of two planes in three places of the audio arena, and two event values of 16
    // slots that one task orders (the tap is written after the writer's task has run), so they share their slots.
    assert_eq!(draft.storage.audio.len, 3 * 2);
    assert_eq!(draft.storage.events.len, 16);
    assert_eq!(plan.silence_width().count(), 2);
    assert_eq!(plan.alignment().get().get(), 256);
}

#[test]
fn the_compiler_is_deterministic() {
    let topology = random_graph(5, 20, 2);
    let first = draft(
        &topology,
        &tutti_graph_spec::RateFloors::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    assert_eq!(
        first,
        draft(
            &topology,
            &tutti_graph_spec::RateFloors::new(),
            &Weights::default(),
            &Strategy::default()
        )
        .unwrap()
    );
}

#[test]
fn every_random_graph_compiles_to_a_plan() {
    let mut taps = 0;
    for seed in 1..=300u64 {
        let nodes = 3 + seed % 40;
        let topology = random_graph(seed, nodes, 1 + seed % 3);
        // The baseline's draft is a plan too: the verifier checks every strategy's output.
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
        taps += plan
            .draft()
            .tasks
            .operations()
            .filter(|(_, operation)| {
                matches!(
                    operation,
                    Operation::DelayAudio(_) | Operation::DelayEvents(_)
                )
            })
            .count();
    }
    // The graphs have delays: the property is not about graphs that need none.
    assert!(taps > 300, "{taps} taps");
}

#[test]
fn any_sequence_of_accepted_edits_compiles_to_a_plan() {
    use tutti_graph_spec::{NodeKey, Port, Wire};
    let mut compiled = 0;
    for seed in 1..=30u64 {
        let mut rng = Rng(seed * 7919 + 1);
        let mut topology = crate::support::new_graph();
        let mut ports = std::collections::BTreeMap::new();
        for key in 1..=12u64 {
            let latency = if rng.below(2) == 0 {
                rng.below(150) as usize
            } else {
                0
            };
            let (declaration, p) =
                crate::support::declaration(latency, tutti_buffers::ChannelMap::MONO, 2);
            topology.add_node(NodeKey::new(key), declaration).unwrap();
            ports.insert(key, p);
        }
        let mut outputs = Vec::new();
        for o in 0..2u64 {
            outputs.push((
                100 + o,
                topology
                    .add_output(NodeKey::new(100 + o), tutti_buffers::ChannelMap::MONO)
                    .unwrap(),
            ));
        }
        for _ in 0..80 {
            let (a, b) = (1 + rng.below(12), 1 + rng.below(12));
            match rng.below(8) {
                0..=3 => {
                    let _ = topology.connect(Wire::audio(
                        Port::new(NodeKey::new(a), ports[&a].audio_out),
                        Port::new(NodeKey::new(b), ports[&b].audio_in),
                    ));
                }
                4 => {
                    let _ = topology.connect(Wire::event(
                        Port::new(NodeKey::new(a), ports[&a].event_out),
                        Port::new(NodeKey::new(b), ports[&b].event_in),
                    ));
                }
                5 => {
                    let (_, input) = outputs[rng.below(2) as usize];
                    let _ = topology.connect(Wire::audio(
                        Port::new(NodeKey::new(a), ports[&a].audio_out),
                        input,
                    ));
                }
                _ => {
                    let wires: Vec<_> = topology.wires().collect();
                    if !wires.is_empty() {
                        let _ = topology.disconnect(wires[rng.below(wires.len() as u64) as usize]);
                    }
                }
            }
            for strategy in [Strategy::default(), Strategy::baseline()] {
                Plan::verify(
                    &topology,
                    &tutti_graph_spec::RateFloors::new(),
                    tutti_graph_plan::draft(
                        &topology,
                        &tutti_graph_spec::RateFloors::new(),
                        &Weights::default(),
                        &strategy,
                    )
                    .unwrap(),
                )
                .unwrap_or_else(|error| panic!("seed {seed}: {error}"));
            }
            compiled += 1;
        }
    }
    assert_eq!(compiled, 2400);
}

/// An event sum is a count of slots: three sources of the largest capacity into one port, past what one output can
/// declare, compile to a plan whose sum holds all of them.
#[test]
fn an_event_sum_past_the_capacity_of_one_output_compiles_with_its_total() {
    use tutti_graph_node::{Declaration, FixedRate};
    use tutti_graph_spec::{NodeKey, Port, Topology, Wire};
    use tutti_units::Latency;
    let big = FixedRate::MAX.get();
    let mut topology = Topology::new();
    let sink = Declaration::new(Latency::ZERO)
        .event_input()
        .build()
        .unwrap();
    let [input] = sink.event_inputs().indices().unwrap();
    topology.add_node(NodeKey::new(100), sink).unwrap();
    for n in 0..3u64 {
        let source = Declaration::new(Latency::ZERO)
            .event_output(FixedRate::new(big).unwrap())
            .build()
            .unwrap();
        let [output] = source.event_outputs().indices().unwrap();
        topology.add_node(NodeKey::new(n), source).unwrap();
        topology
            .connect(Wire::event(
                Port::new(NodeKey::new(n), output),
                Port::new(NodeKey::new(100), input),
            ))
            .unwrap();
    }
    let plan = compile(
        &topology,
        &tutti_graph_spec::RateFloors::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    let mut sizes: Vec<u64> = plan.draft().program.events.iter().map(Rate::get).collect();
    sizes.sort_unstable();
    let big = u64::from(big);
    assert_eq!(sizes, [big, big, big, 3 * big]);
}

/// `S` emits [`FixedRate::MAX`] events and `M` emits `factor` events for each of them.
fn multiplied(factor: u32) -> tutti_graph_spec::Topology {
    use tutti_graph_node::{Declaration, EventSink, EventSource, FixedRate, RelativeRate};
    use tutti_graph_spec::{NodeKey, Port, Topology, Wire};
    use tutti_units::Latency;
    let source = Declaration::new(Latency::ZERO)
        .event_output(FixedRate::MAX)
        .build()
        .unwrap();
    let [output] = source.event_outputs().indices().unwrap();
    let probe = Declaration::new(Latency::ZERO)
        .event_input()
        .build()
        .unwrap();
    let [input] = probe.event_inputs().indices().unwrap();
    let multiplier = Declaration::new(Latency::ZERO)
        .event_input()
        .event_output(RelativeRate::new(FixedRate::ZERO).plus(input, factor))
        .build()
        .unwrap();
    let mut topology = Topology::new();
    topology.add_node(NodeKey::new(1), source).unwrap();
    topology.add_node(NodeKey::new(2), multiplier).unwrap();
    topology
        .connect(Wire::event(
            Port::new(NodeKey::new(1), EventSource::from(output)),
            Port::new(NodeKey::new(2), EventSink::from(input)),
        ))
        .unwrap();
    topology
}

#[test]
fn values_that_pass_what_an_arena_counts_are_refused_by_name() {
    use tutti_graph_plan::CompileError;
    use tutti_graph_spec::Signal;
    // 2^20 events in and 4095 out for each: 2^20 + 4095 * 2^20 = 2^32 slots side by side, one past
    // `u32::MAX`.
    let error = draft(
        &multiplied(4095),
        &tutti_graph_spec::RateFloors::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap_err();
    assert_eq!(
        error,
        CompileError::ArenaTooLarge {
            signal: Signal::Event,
            units: 1 << 32,
        }
    );
    // 4094 out for each: 2^32 - 2^20 slots, within `u32::MAX`.
    let fits = 4094;
    draft(
        &multiplied(fits),
        &tutti_graph_spec::RateFloors::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
}
