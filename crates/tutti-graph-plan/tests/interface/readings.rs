//! The decided paths of the compiler, counted: the diamond's buffers, a shared line, the delay memory, the feeder of a
//! line, and what a removal can do to an event sum.

use crate::support::{Readings, declaration, diamond, new_graph, random_graph};
use tutti_buffers::ChannelMap;
use tutti_graph_node::{Declaration, Rate};
use tutti_graph_plan::{Strategy, Weights, compile};
use tutti_graph_spec::{AudioLineSource, NodeKey, Plan, Port, Site, Topology, Wire};
use tutti_units::{Latency, Samples};

fn stats_of(topology: &Topology, strategy: &Strategy) -> Readings {
    Readings::new(
        &compile(
            topology,
            &tutti_graph_spec::Lifetimes::new(),
            &Weights::default(),
            strategy,
        )
        .unwrap(),
    )
}

fn stats(topology: &Topology) -> Readings {
    stats_of(topology, &Strategy::default())
}

/// The diamond of the model: the writer feeds the line, so the value of `A`, which only feeds a line, is dead once `A`
/// has run. The dataflow strategy places its six stereo values in three places (six planes), where the staged strategy needs four.
#[test]
fn the_diamond_needs_three_places_for_its_audio_values() {
    let s = stats(&diamond());
    assert_eq!(s.audio_arena_planes, 3 * 2);
    let staged = stats_of(&diamond(), &Strategy::staged());
    assert_eq!(staged.audio_arena_planes, 4 * 2);
    assert_eq!((s.lines, s.audio_line_frames, s.delays), (2, 384, 2));
}

/// Point 1, a source that two nodes in two tasks need delayed, the shape where sharing matters: `S` fans out
/// to `A` and `B` (latency 0), which join a mixer with a slow path `L` (latency `slow`) beside them. The wires
/// from `S` to `A` and `B` need nothing; to see sharing, two mixers `M1` and `M2` each take `S` directly and
/// `L`, so the wire `S -> M1` and the wire `S -> M2` each wait `slow`, in two tasks.
fn fan_out_graph(slow: usize) -> Topology {
    let map = ChannelMap::MONO;
    let mut topology = new_graph();
    let mut ports = Vec::new();
    for (key, latency) in [(1u64, 0usize), (2, slow), (3, 0), (4, 0)] {
        let (declaration, p) = declaration(latency, map, 1);
        topology.add_node(NodeKey::new(key), declaration).unwrap();
        ports.push(p);
    }
    let audio = |from: u64, to: u64| {
        Wire::audio(
            Port::new(NodeKey::new(from), ports[from as usize - 1].audio_out),
            Port::new(NodeKey::new(to), ports[to as usize - 1].audio_in),
        )
    };
    // S (1) is wired to the slow node L (2) and to both mixers (3, 4); L is wired to both mixers.
    for wire in [
        audio(1, 2),
        audio(1, 3),
        audio(1, 4),
        audio(2, 3),
        audio(2, 4),
    ] {
        topology.connect(wire).unwrap();
    }
    topology
}

/// A source whose line two tasks delay is one line with one delay, at the end of the source's task; neither reader's task
/// waits for the other's, so the longest path is three tasks.
#[test]
fn a_line_that_two_tasks_delay_is_one_line_and_one_delay() {
    let topology = fan_out_graph(1000);
    let s = stats(&topology);
    assert_eq!(
        (s.lines, s.audio_line_frames, s.delays, s.depth),
        (1, 1000, 1, 3)
    );
}

/// An output of 16 wires that waits 1000 frames has one line after the sum and one delay.
#[test]
fn an_output_after_a_sum_costs_one_line() {
    let (wires, slack) = (16u64, 1000usize);
    let topology = wide_output_graph(wires, slack);
    let s = stats(&topology);
    assert_eq!((s.lines, s.audio_line_frames, s.delays), (1, slack, 1));
}

/// Point 2: one output of `wires` wires of latency-0 sources, and a second output that waits for a node of latency
/// `slack`. The first output waits `slack` frames. One line after its sum, or a longer line on each source.
fn wide_output_graph(wires: u64, slack: usize) -> Topology {
    let map = ChannelMap::MONO;
    let mut topology = new_graph();
    let mut ports = Vec::new();
    let source = |latency: usize| -> (Declaration, tutti_graph_node::AudioOutput) {
        let declaration = Declaration::builder()
            .latency(Latency::new(Samples::new(latency)).unwrap())
            .audio_output(map)
            .build()
            .unwrap();
        let [out] = declaration.audio_outputs().indices().unwrap();
        (declaration, out)
    };
    for key in 1..=wires {
        let (declaration, out) = source(0);
        topology.add_node(NodeKey::new(key), declaration).unwrap();
        ports.push(out);
    }
    let (declaration, slow_out) = source(slack);
    topology.add_node(NodeKey::new(1000), declaration).unwrap();
    let wide = topology.add_output(NodeKey::new(2000), map).unwrap();
    let slow = topology.add_output(NodeKey::new(2001), map).unwrap();
    for key in 1..=wires {
        topology
            .connect(Wire::audio(
                Port::new(NodeKey::new(key), ports[key as usize - 1]),
                wide,
            ))
            .unwrap();
    }
    topology
        .connect(Wire::audio(Port::new(NodeKey::new(1000), slow_out), slow))
        .unwrap();
    topology
}

/// Delaying the sum by `s` frames and summing the delayed wires give the same bits: a delay is a copy, and
/// the order of the sum stays the order of the sources.
#[test]
fn delaying_the_sum_and_delaying_each_wire_give_the_same_bits() {
    let mut rng = crate::support::Rng(0x5eed);
    let wires: Vec<Vec<f64>> = (0..5)
        .map(|_| {
            (0..300)
                .map(|_| {
                    f64::from_bits(rng.next_u64() >> 2) % 1.0e6
                        * if rng.below(2) == 0 { 1.0 } else { -1.0 }
                })
                .collect()
        })
        .collect();
    let delay = |x: &[f64], s: usize| -> Vec<f64> {
        (0..x.len())
            .map(|t| if t >= s { x[t - s] } else { 0.0 })
            .collect()
    };
    let sum = |inputs: &[Vec<f64>]| -> Vec<f64> {
        (0..300)
            .map(|t| inputs.iter().fold(0.0, |acc, x| acc + x[t]))
            .collect()
    };
    let s = 37;
    let after = delay(&sum(&wires), s);
    let each = sum(&wires.iter().map(|x| delay(x, s)).collect::<Vec<_>>());
    assert!(
        after
            .iter()
            .zip(&each)
            .all(|(a, b)| a.to_bits() == b.to_bits())
    );
}

/// Ten seconds at the highest rate, in frames: the longest wait the delay memory tests build.
const SLOW: usize = 10 * 192_000;

/// Point 13: a graph of `ports` sources of latency 0 and one of ten seconds at 192 kHz, all into one mixer: each of
/// the sources waits the whole of it.
fn worst_case_graph(ports: u64) -> Topology {
    let map = ChannelMap::STEREO;
    let mut topology = new_graph();
    let mut outs = Vec::new();
    let source = |latency: Latency| {
        let declaration = Declaration::builder()
            .latency(latency)
            .audio_output(map)
            .build()
            .unwrap();
        let [out] = declaration.audio_outputs().indices().unwrap();
        (declaration, out)
    };
    for key in 1..=ports {
        let (declaration, out) = source(Latency::ZERO);
        topology.add_node(NodeKey::new(key), declaration).unwrap();
        outs.push(out);
    }
    let (slow, slow_out) = source(Latency::new(Samples::new(SLOW)).unwrap());
    topology.add_node(NodeKey::new(1000), slow).unwrap();
    let mixer = Declaration::builder()
        .audio_input(map)
        .audio_input(map)
        .build()
        .unwrap();
    let [mix_a, mix_b] = mixer.audio_inputs().indices().unwrap();
    // Two mixers, so each source port feeds two wires that wait, and one line holds both.
    for mixer_key in [2000u64, 2001] {
        topology
            .add_node(NodeKey::new(mixer_key), mixer.clone())
            .unwrap();
        for key in 1..=ports {
            topology
                .connect(Wire::audio(
                    Port::new(NodeKey::new(key), outs[key as usize - 1]),
                    Port::new(NodeKey::new(mixer_key), mix_a),
                ))
                .unwrap();
        }
        topology
            .connect(Wire::audio(
                Port::new(NodeKey::new(1000), slow_out),
                Port::new(NodeKey::new(mixer_key), mix_b),
            ))
            .unwrap();
    }
    topology
}

#[test]
fn the_delay_memory_is_one_line_per_source_port() {
    let ports = 100u64;
    let topology = worst_case_graph(ports);
    let new = stats(&topology);
    // One line of the slow path's length and two channels for each of the 100 ports, though 200 wires wait.
    assert_eq!(new.lines, ports as usize);
    assert_eq!(new.audio_line_frames, ports as usize * SLOW * 2);
}

/// Point 8: a task's head is the compiler's: the verifier checks that it is a vertex of the graph with one task, and
/// not that it heads its chain. A wrong one changes no operation.
#[test]
fn a_task_head_that_does_not_head_its_chain_is_accepted_and_changes_no_operation() {
    let topology = diamond();
    let plan = compile(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    // The task of M, whose head is 4, takes the head 5: the output, which has no task of its own.
    let mut other = plan.draft().clone();
    other.tasks = crate::support::rebuild(&other.tasks, |mut task| {
        if task.head == NodeKey::new(4) {
            task.head = NodeKey::new(5);
        }
        task
    });
    let other = Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), other).unwrap();
    assert!(
        plan.draft().tasks.operations().map(|(_, o)| o).eq(other
            .draft()
            .tasks
            .operations()
            .map(|(_, o)| o))
    );
}

/// Decided: a delay that several readers share is the last operation of the task of its feeder, and the readers' tasks
/// come after that task and not after each other.
#[test]
fn a_shared_delay_is_at_the_end_of_the_task_of_its_feeder() {
    use tutti_graph_spec::{Operation, TaskId};
    let topology = fan_out_graph(1000);
    let plan = compile(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    let tasks = &plan.draft().tasks;
    let delays: Vec<(u64, bool)> = tasks
        .operations()
        .filter(|(_, operation)| matches!(operation, Operation::DelayAudio(_)))
        .map(|(id, _)| {
            let task = tasks.task(id.task).unwrap();
            (
                task.head.get(),
                id.index() as usize + 1 == task.operations.len(),
            )
        })
        .collect();
    // One delay, in the task headed by the source 1 that feeds the line, as its last operation.
    assert_eq!(delays, [(1, true)]);
    let task_of = |source: u64| -> TaskId {
        tasks
            .tasks()
            .find(|(_, task)| task.head.get() == source)
            .map(|(id, _)| id)
            .unwrap()
    };
    let reaches = |from: TaskId, to: TaskId| {
        let mut stack = vec![from];
        let mut seen = std::collections::BTreeSet::new();
        while let Some(task) = stack.pop() {
            if seen.insert(task) {
                stack.extend(tasks.successors(task).iter().copied());
            }
        }
        seen.contains(&to)
    };
    // Mixers 3 and 4 both follow the feeder's task, and neither follows the other.
    assert!(reaches(task_of(1), task_of(3)) && reaches(task_of(1), task_of(4)));
    assert!(!reaches(task_of(3), task_of(4)) && !reaches(task_of(4), task_of(3)));
}

/// A line is fed by the operation its source names, so the draft records no feeder and two plans of one graph compiled
/// under different weights have the same program, the same lines, the same edges and the same offsets: only the priorities
/// differ.
#[test]
fn two_plans_of_one_graph_under_different_weights_have_equal_programs() {
    let topology = random_graph(11, 30, 2);
    let heavy: Weights = topology
        .nodes()
        .map(|(n, _)| (n, core::time::Duration::from_micros(1 + n.get() % 7)))
        .collect();
    let light: Weights = topology
        .nodes()
        .map(|(n, _)| (n, core::time::Duration::from_micros(100 - n.get() % 7)))
        .collect();
    let (a, b) = (
        compile(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            &heavy,
            &Strategy::default(),
        )
        .unwrap(),
        compile(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            &light,
            &Strategy::default(),
        )
        .unwrap(),
    );
    assert_eq!(a.draft().program, b.draft().program);
    assert_eq!(a.draft().storage, b.draft().storage);
    assert_eq!(
        crate::support::successor_lists(&a.draft().tasks),
        crate::support::successor_lists(&b.draft().tasks)
    );
    assert_ne!(
        a.draft().tasks.priority(),
        b.draft().tasks.priority(),
        "the priorities differ"
    );
}

/// A removal cannot make a graph that does not compile: an event sum holds the sum of its sources' rates, whether or not its
/// wires wait. Two event outputs of rate 1024 into one port: removing the wire that kept one of them aligned gives it a
/// slack, and the graph still compiles, its sum holds 2048 events and its line has its source's rate.
#[test]
fn a_removal_that_gives_an_event_wire_a_slack_still_compiles() {
    use tutti_graph_node::FixedRate;
    let mut g = new_graph();
    let k = NodeKey::new;
    let m = ChannelMap::MONO;
    let decl = |latency: usize, audio_in: bool, event_in: bool, event_out: Option<u32>| {
        let mut b = Declaration::builder()
            .latency(Latency::new(Samples::new(latency)).unwrap())
            .audio_output(m);
        if audio_in {
            b = b.audio_input(m);
        }
        if event_in {
            b = b.event_input();
        }
        if let Some(c) = event_out {
            b = b.event_output(FixedRate::new(c).unwrap());
        }
        b.build().unwrap()
    };
    let q = decl(100, false, false, None);
    let x = decl(0, true, false, Some(1024));
    let y = decl(0, true, false, Some(1024));
    let r = decl(100, false, false, None);
    let mixer = decl(0, true, true, None);
    let [q_out] = q.audio_outputs().indices().unwrap();
    let [x_in] = x.audio_inputs().indices().unwrap();
    let [x_ev] = x.event_outputs().indices().unwrap();
    let [y_ev] = y.event_outputs().indices().unwrap();
    let [y_in] = y.audio_inputs().indices().unwrap();
    let [r_out] = r.audio_outputs().indices().unwrap();
    let [m_in] = mixer.audio_inputs().indices().unwrap();
    let [m_ev] = mixer.event_inputs().indices().unwrap();
    for (n, d) in [(1u64, q), (2, x), (3, y), (4, r), (5, mixer)] {
        g.add_node(k(n), d).unwrap();
    }
    let q_to_x = Wire::audio(Port::new(k(1), q_out), Port::new(k(2), x_in));
    g.connect(q_to_x).unwrap();
    g.connect(Wire::audio(Port::new(k(4), r_out), Port::new(k(3), y_in)))
        .unwrap();
    g.connect(Wire::audio(Port::new(k(4), r_out), Port::new(k(5), m_in)))
        .unwrap();
    g.connect(Wire::event(Port::new(k(2), x_ev), Port::new(k(5), m_ev)))
        .unwrap();
    g.connect(Wire::event(Port::new(k(3), y_ev), Port::new(k(5), m_ev)))
        .unwrap();
    assert!(
        compile(
            &g,
            &tutti_graph_spec::Lifetimes::new(),
            &Weights::default(),
            &Strategy::default()
        )
        .is_ok()
    );
    assert_eq!(g.disconnect(q_to_x), Ok(true), "removal is not refused");
    let plan = compile(
        &g,
        &tutti_graph_spec::Lifetimes::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    let draft = plan.draft();
    let sizes: Vec<Rate> = draft.program.events.iter().collect();
    assert_eq!(
        sizes.iter().max(),
        Some(&Rate::new(2048)),
        "the sum of 1024 and 1024"
    );
    let lines: Vec<_> = plan
        .event_lines()
        .iter()
        .map(|line| (line.length.get(), line.size))
        .collect();
    assert_eq!(
        lines,
        [(100, Rate::new(1024))],
        "one line, of the rate of its source"
    );
}

/// The figures the reference works out by hand for the diamond: the arrivals and the alignment, slack on exactly the
/// wire from `A` and the event wire, one line for each with that slack as its length, and both event values in one
/// place of the source's rate.
#[test]
fn the_diamond_has_the_timing_lines_and_places_the_reference_works_out() {
    let topology = diamond();
    let timing = topology.timing();
    let arrivals: Vec<(u64, usize)> = timing
        .arrivals()
        .map(|(node, arrival)| (node.get(), arrival.get().get()))
        .collect();
    assert_eq!(arrivals, [(1, 0), (2, 0), (3, 0), (4, 256), (5, 256)]);
    assert_eq!(timing.alignment().get().get(), 256);
    let slack = |wire: Wire| timing.slack(Site::Wire(wire)).unwrap().get();
    let slacks: Vec<usize> = topology.wires().map(slack).collect();
    // `w1` to `w6` in the order the fixture connects them: S to A, S to B, A to M, B to M, M to Out, S's events to M.
    assert_eq!(slacks, [0, 0, 192, 0, 0, 256]);
    assert_eq!(
        timing.slack(Site::Output(NodeKey::new(5))).unwrap().get(),
        0
    );
    let plan = compile(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    // The line of `A`'s output, the source of `w3`, and of `S`'s events, the source of `w5`: the only lines.
    let wires: Vec<Wire> = topology.wires().collect();
    let (Wire::Audio { from: from_a, .. }, Wire::Event { from: from_s, .. }) = (wires[2], wires[5])
    else {
        panic!("w3 is audio and w5 events: {wires:?}")
    };
    assert_eq!((plan.audio_lines().len(), plan.event_lines().len()), (1, 1));
    let audio_line = plan
        .audio_lines()
        .get(AudioLineSource::Source(from_a))
        .unwrap();
    assert_eq!(
        (
            from_a.node.get(),
            audio_line.length.get(),
            audio_line.size.count()
        ),
        (2, 192, 2)
    );
    let event_line = plan.event_lines().get(from_s).unwrap();
    assert_eq!((from_s.node.get(), event_line.length.get()), (1, 256));
    let storage = &plan.draft().storage;
    assert_eq!(storage.audio.len, 3 * 2);
    assert_eq!(
        (storage.events.len, &storage.events.offsets[..]),
        (16, &[0, 0][..])
    );
}
