//! Edits made while another thread renders, and the workers that join a block.

use crate::nodes::{Counter, Gain, Meeting, Threads};
use crate::rig::{add_speaker, audio_wire, declaration_of, graph_f64, key};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tutti_graph::{ChannelMap, CommitError, Generation, Graph, Node, Port, Renderer, Samples};

/// The most turns a loop below takes before the test fails: it only guards a hang.
const TURNS: usize = 10_000_000;

/// Adds `node` under `at` and wires its one output to the output `to`.
fn add_to_output(graph: &mut Graph<f64>, node_key: u64, node: Box<dyn Node<f64>>, to: u64) {
    graph.add(key(node_key), node).unwrap();
    let wire = audio_wire(graph, node_key, to);
    graph.connect(wire).unwrap();
}

/// Commits, retrying while the renderer has not adopted the previous commit.
fn commit_when_adopted(
    graph: &mut Graph<f64>,
    audio: &std::thread::JoinHandle<(Vec<f64>, Vec<f64>)>,
) -> Generation {
    for _ in 0..TURNS {
        match graph.commit() {
            Ok(ticket) => return ticket,
            Err(CommitError::InFlight) => {
                assert!(!audio.is_finished(), "the renderer ended before it adopted");
                std::thread::yield_now();
            }
            Err(other) => panic!("the commit failed: {other}"),
        }
    }
    panic!("the renderer never adopted the previous commit");
}

/// A control thread edits and commits while another thread renders: the counter chain on output 901, which no edit
/// touches, renders the analytic figure frame after frame across every commit, and output 900 renders the figure of the
/// counter each round adds from the block that adopts it.
#[test]
fn the_audio_thread_renders_the_figure_across_commits_the_control_thread_makes_at_the_same_time() {
    const ROUNDS: usize = 40;
    let (mut graph, mut renderer, _log) = graph_f64(2, 128);
    graph.add_output(key(900), ChannelMap::MONO).unwrap();
    graph.add(key(1), Counter(1.0)).unwrap();
    graph.add(key(2), Gain(2.0)).unwrap();
    let wire = audio_wire(&graph, 1, 2);
    graph.connect(wire).unwrap();
    let [gain_out] = declaration_of(&graph, 2).audio_outputs().indices().unwrap();
    add_speaker(&mut graph, 901, Port::new(key(2), gain_out));
    let done = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&done);
    let audio = std::thread::spawn(move || {
        let mut seen = Vec::new();
        let mut churn = Vec::new();
        while !stop.load(Ordering::Acquire) {
            renderer.render(Samples::new(64), |_, output, planes| {
                if output == key(901) {
                    seen.extend_from_slice(planes.plane(0));
                } else if output == key(900) {
                    churn.extend_from_slice(planes.plane(0));
                }
            });
        }
        (seen, churn)
    });
    // Each round adds a node to the other output and removes it, so each is a commit.
    let mut last = commit_when_adopted(&mut graph, &audio);
    for round in 0..ROUNDS as u64 {
        let node_key = 100 + round;
        add_to_output(&mut graph, node_key, Box::new(Counter(3.0)), 900);
        let ticket = commit_when_adopted(&mut graph, &audio);
        assert!(ticket != last && ticket.has_reached(last));
        last = ticket;
        graph.remove(key(node_key)).unwrap();
        graph.reclaim();
    }
    let ticket = commit_when_adopted(&mut graph, &audio);
    for _ in 0..TURNS {
        if graph.is_running(ticket) {
            break;
        }
        assert!(!audio.is_finished(), "the renderer ended before it adopted");
        std::thread::yield_now();
    }
    assert!(graph.is_running(ticket));
    done.store(true, Ordering::Release);
    let (seen, churn) = audio.join().unwrap();
    assert!(seen.len() >= 64);
    for (frame, value) in seen.iter().enumerate() {
        assert_eq!(*value, 2.0 * (frame as f64 + 1.0), "frame {frame}");
    }
    // Each counter the churn output heard starts at 3 and steps by 3: one span for each round, each at least one block long
    // because a commit waits for a block to be rendered since the last, with zeros only before the first and after the
    // last.
    let first = churn.iter().position(|v| *v != 0.0).unwrap();
    let last = churn.iter().rposition(|v| *v != 0.0).unwrap();
    let sounding = &churn[first..=last];
    assert!(sounding.iter().all(|v| *v != 0.0), "a gap between counters");
    let mut starts: Vec<usize> = (0..sounding.len())
        .filter(|&i| sounding[i] == 3.0)
        .collect();
    starts.push(sounding.len());
    let spans: Vec<&[f64]> = starts.windows(2).map(|w| &sounding[w[0]..w[1]]).collect();
    assert_eq!(spans.len(), ROUNDS);
    for (round, span) in spans.iter().enumerate() {
        assert!(
            span.len() >= 64,
            "round {round} sounded {} frames",
            span.len()
        );
        for (frame, value) in span.iter().enumerate() {
            assert_eq!(
                *value,
                3.0 * (frame as f64 + 1.0),
                "round {round} frame {frame}"
            );
        }
    }
}

/// The bit-identity of a render at any worker count is worth something only if workers run tasks: each of 16 tasks waits
/// until two threads have run one.
#[test]
fn workers_really_join_a_block() {
    let threads: Threads = Arc::new(Mutex::new(std::collections::HashSet::new()));
    let (mut graph, mut renderer, _log) = graph_f64(3, 128);
    graph.add_output(key(100), ChannelMap::MONO).unwrap();
    for node_key in 1..=16 {
        add_to_output(
            &mut graph,
            node_key,
            Box::new(Meeting(Arc::clone(&threads))),
            100,
        );
    }
    graph.commit().unwrap();
    renderer.render(Samples::new(64), |_, _, _| {});
    let count = threads.lock().unwrap().len();
    assert!(count >= 2, "tasks ran on {count} thread(s)");
}

/// The bytes the graph holds right after each of `rounds` commits that replace the source by one of the same shape and
/// are each adopted by one render before the next, with no `reclaim` between: after the commit that sends an instance, the
/// memory holds the running instance and that one, and the drain before the send has freed the one the renderer gave back.
fn bytes_after_each_commit(rounds: usize) -> (usize, Vec<usize>) {
    let (mut graph, mut renderer, _log) = crate::rig::graph();
    let output = graph.add_output(key(9), ChannelMap::MONO).unwrap();
    let source = crate::rig::add_constant(&mut graph, 1, 0, 0.5);
    graph
        .connect(tutti_graph::Wire::audio(source, output))
        .unwrap();
    graph.commit().unwrap();
    crate::rig::render(&mut renderer, crate::rig::BLOCK, 9);
    graph.reclaim();
    let one = graph.memory().allocated();
    let mut after = Vec::new();
    for _ in 0..rounds {
        graph.remove(key(1)).unwrap();
        let source = crate::rig::add_constant(&mut graph, 1, 0, 0.5);
        graph
            .connect(tutti_graph::Wire::audio(source, output))
            .unwrap();
        graph.commit().unwrap();
        after.push(graph.memory().allocated());
        crate::rig::render(&mut renderer, crate::rig::BLOCK, 9);
    }
    (one, after)
}

#[test]
fn a_commit_frees_the_instances_the_renderer_gave_back_before_it_builds_the_next() {
    let (one, after) = bytes_after_each_commit(6);
    assert!(one > 0);
    // The running instance and the one just sent, and not the ones before them.
    assert_eq!(after, [2 * one; 6]);
}

/// Commits that race renders on another thread are each adopted, and once the last is adopted and the graph has collected,
/// the memory holds the one instance the renderer runs: none the renderer gave back was left in the queue or freed twice.
#[test]
fn commits_racing_renders_leave_one_instance_in_memory_and_each_is_adopted() {
    const ROUNDS: usize = 300;
    let (mut graph, mut renderer, _log) = crate::rig::graph();
    let output = graph.add_output(key(9), ChannelMap::MONO).unwrap();
    let source = crate::rig::add_constant(&mut graph, 1, 0, 0.5);
    graph
        .connect(tutti_graph::Wire::audio(source, output))
        .unwrap();
    graph.commit().unwrap();
    crate::rig::render(&mut renderer, crate::rig::BLOCK, 9);
    graph.reclaim();
    let one = graph.memory().allocated();
    let done = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&done);
    let audio = std::thread::spawn(move || {
        let mut heard = Vec::new();
        while !stop.load(Ordering::Acquire) {
            heard.extend(crate::rig::render(&mut renderer, crate::rig::BLOCK, 9));
        }
        (renderer, heard)
    });
    let mut last = graph.commit().unwrap();
    for _ in 0..ROUNDS {
        graph.remove(key(1)).unwrap();
        let source = crate::rig::add_constant(&mut graph, 1, 0, 0.5);
        graph
            .connect(tutti_graph::Wire::audio(source, output))
            .unwrap();
        let ticket = loop_commit(&mut graph, &audio);
        assert!(ticket != last && ticket.has_reached(last));
        last = ticket;
    }
    for _ in 0..TURNS {
        if graph.is_running(last) {
            break;
        }
        assert!(!audio.is_finished(), "the renderer ended before it adopted");
        std::thread::yield_now();
    }
    assert!(graph.is_running(last));
    done.store(true, Ordering::Release);
    // The renderer stays alive, so the instance it runs is not given back.
    let (_renderer, heard) = audio.join().unwrap();
    assert!(heard.iter().all(|value| *value == 0.5));
    graph.reclaim();
    assert_eq!(graph.memory().allocated(), one);
}

/// Commits, retrying while the renderer has not adopted the previous commit.
fn loop_commit(
    graph: &mut Graph<f32>,
    audio: &std::thread::JoinHandle<(Renderer<f32>, Vec<f32>)>,
) -> Generation {
    for _ in 0..TURNS {
        match graph.commit() {
            Ok(ticket) => return ticket,
            Err(CommitError::InFlight) => {
                assert!(!audio.is_finished(), "the renderer ended before it adopted");
                std::thread::yield_now();
            }
            Err(other) => panic!("the commit failed: {other}"),
        }
    }
    panic!("the renderer never adopted the previous commit");
}
