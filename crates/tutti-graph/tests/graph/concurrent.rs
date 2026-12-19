//! Edits made while another thread renders, and the workers that join a block.

use crate::nodes::{Counter, Gain, SlowSource};
use crate::rig::graph_f64;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tutti_graph::{ChannelMap, CommitError, Generation, Graph, NodeKey, Port, Samples, Wire};

/// The most turns a loop below takes before the test fails: it only guards a hang.
const TURNS: usize = 10_000_000;

fn key(n: u64) -> NodeKey {
    NodeKey::new(n)
}

/// Adds `node` under `at` and wires its one output to the one input of the output `to`.
fn add_to_output(
    graph: &mut Graph<f64>,
    at: u64,
    node: Box<dyn tutti_graph::Node<f64>>,
    to: Port<tutti_graph::AudioInput>,
) -> Port<tutti_graph::AudioOutput> {
    let declaration = graph.add(key(at), node).unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    let from = Port::new(key(at), out);
    graph.connect(Wire::audio(from, to)).unwrap();
    from
}

/// Commits, retrying while the renderer has not adopted the previous commit.
fn commit_when_adopted(
    graph: &mut Graph<f64>,
    audio: &std::thread::JoinHandle<Vec<f64>>,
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
/// touches, renders the analytic figure frame after frame across every commit.
#[test]
fn the_audio_thread_renders_the_figure_across_commits_the_control_thread_makes_at_the_same_time() {
    let (mut graph, mut renderer, _log) = graph_f64(2, 128);
    let steady = graph.add_output(key(901), ChannelMap::MONO).unwrap();
    let churn = graph.add_output(key(900), ChannelMap::MONO).unwrap();
    let counter = graph.add(key(1), Box::new(Counter(1.0))).unwrap();
    let [counter_out] = counter.audio_outputs().indices().unwrap();
    let gain = graph.add(key(2), Box::new(Gain(2.0))).unwrap();
    let [gain_in] = gain.audio_inputs().indices().unwrap();
    let [gain_out] = gain.audio_outputs().indices().unwrap();
    graph
        .connect(Wire::audio(
            Port::new(key(1), counter_out),
            Port::new(key(2), gain_in),
        ))
        .unwrap();
    graph
        .connect(Wire::audio(Port::new(key(2), gain_out), steady))
        .unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&done);
    let audio = std::thread::spawn(move || {
        let mut seen = Vec::new();
        while !stop.load(Ordering::Acquire) {
            renderer.render(Samples::new(64), |_, output, planes| {
                if output == key(901) {
                    seen.extend_from_slice(planes.plane(0));
                }
            });
        }
        seen
    });
    // Each round adds a node to the other output and removes it, so each is a commit.
    let mut last = commit_when_adopted(&mut graph, &audio);
    for round in 0..40u64 {
        let at = 100 + round;
        add_to_output(&mut graph, at, Box::new(Counter(3.0)), churn);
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
    let seen = audio.join().unwrap();
    assert!(seen.len() >= 64);
    for (frame, value) in seen.iter().enumerate() {
        assert_eq!(*value, 2.0 * (frame as f64 + 1.0), "frame {frame}");
    }
}

/// The bit-identity of a render at any worker count is worth something only if workers run tasks.
#[test]
fn workers_really_join_a_block() {
    let threads = Arc::new(Mutex::new(HashSet::new()));
    let (mut graph, mut renderer, _log) = graph_f64(3, 128);
    let output = graph.add_output(key(100), ChannelMap::MONO).unwrap();
    for at in 1..=16 {
        add_to_output(
            &mut graph,
            at,
            Box::new(SlowSource(Arc::clone(&threads))),
            output,
        );
    }
    graph.commit().unwrap();
    for _ in 0..20 {
        renderer.render(Samples::new(64), |_, _, _| {});
    }
    let count = threads.lock().unwrap().len();
    assert!(count >= 2, "tasks ran on {count} thread(s)");
}
