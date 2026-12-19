//! Edits made while another thread renders, and the workers that join a block.

use crate::nodes::{Counter, Gain, Meeting, Threads};
use crate::rig::{audio_wire, declaration_of, graph_f64, key, speaker};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tutti_graph::{ChannelMap, CommitError, Generation, Graph, Node, Port, Samples};

/// The most turns a loop below takes before the test fails: it only guards a hang.
const TURNS: usize = 10_000_000;

/// Adds `node` under `at` and wires its one output to the output `to`.
fn add_to_output(graph: &mut Graph<f64>, at: u64, node: Box<dyn Node<f64>>, to: u64) {
    graph.add(key(at), node).unwrap();
    let wire = audio_wire(graph, at, to);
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
    graph.add(key(1), Box::new(Counter(1.0))).unwrap();
    graph.add(key(2), Box::new(Gain(2.0))).unwrap();
    let wire = audio_wire(&graph, 1, 2);
    graph.connect(wire).unwrap();
    let [gain_out] = declaration_of(&graph, 2).audio_outputs().indices().unwrap();
    speaker(&mut graph, 901, Port::new(key(2), gain_out));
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
        let at = 100 + round;
        add_to_output(&mut graph, at, Box::new(Counter(3.0)), 900);
        let ticket = commit_when_adopted(&mut graph, &audio);
        assert!(ticket != last && ticket.has_reached(last));
        last = ticket;
        graph.remove(key(at)).unwrap();
        graph.collect();
    }
    let ticket = commit_when_adopted(&mut graph, &audio);
    for _ in 0..TURNS {
        if graph.is_adopted(ticket) {
            break;
        }
        assert!(!audio.is_finished(), "the renderer ended before it adopted");
        std::thread::yield_now();
    }
    assert!(graph.is_adopted(ticket));
    done.store(true, Ordering::Release);
    let (seen, churn) = audio.join().unwrap();
    assert!(seen.len() >= 64);
    for (frame, value) in seen.iter().enumerate() {
        assert_eq!(*value, 2.0 * (frame as f64 + 1.0), "frame {frame}");
    }
    // Each counter the churn output heard starts at 3 and steps by 3: one run for each round, each at least one block long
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
    let runs: Vec<&[f64]> = starts.windows(2).map(|w| &sounding[w[0]..w[1]]).collect();
    assert_eq!(runs.len(), ROUNDS);
    for (round, run) in runs.iter().enumerate() {
        assert!(
            run.len() >= 64,
            "round {round} sounded {} frames",
            run.len()
        );
        for (frame, value) in run.iter().enumerate() {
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
    for at in 1..=16 {
        add_to_output(&mut graph, at, Box::new(Meeting(Arc::clone(&threads))), 100);
    }
    graph.commit().unwrap();
    renderer.render(Samples::new(64), |_, _, _| {});
    let count = threads.lock().unwrap().len();
    assert!(count >= 2, "tasks ran on {count} thread(s)");
}
