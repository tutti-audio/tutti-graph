//! `Commit::interrupts_sound`: whether sound that is on its way can come out later, or not at all.

use tutti_graph::{Commit, Graph, NodeKey, Renderer, Wire};

use crate::nodes::{OncePerBlockSource, Recorder, event_log};
use crate::rig::{
    add_constant, add_speaker, audio_wire, event_wire, graph, graph_f64, key, render, render_bits,
};

/// The output that most of these tests wire to.
const SPEAKER: u64 = 100;
/// A second output, for delays before an output.
const OTHER_SPEAKER: u64 = 101;

/// A graph that plays node 1, of no latency, and node 2, of 48 frames, into one output: the wire of
/// node 1 is delayed by 48 frames to line the two up. It is running.
struct Playing {
    graph: Graph<f32>,
    renderer: Renderer<f32>,
}

impl Playing {
    fn new() -> Self {
        let (mut graph, renderer, _) = graph();
        let early = add_constant(&mut graph, 1, 0, 0.25);
        let speaker = add_speaker(&mut graph, SPEAKER, early);
        let late = add_constant(&mut graph, 2, 48, 0.5);
        graph.connect(Wire::audio(late, speaker)).unwrap();
        let mut playing = Self { graph, renderer };
        playing.commit();
        playing.render();
        playing
    }

    /// Adds a source of `latency` frames under `key`, and wires it to the first output.
    fn add_source(&mut self, key: u64, latency: usize) {
        let source = add_constant(&mut self.graph, key, latency, 0.125);
        let speaker = audio_wire(&self.graph, 1, SPEAKER);
        let Wire::Audio { to, .. } = speaker else {
            unreachable!("it is an audio wire");
        };
        self.graph.connect(Wire::audio(source, to)).unwrap();
    }

    fn commit(&mut self) -> Commit {
        self.graph.commit().unwrap()
    }

    fn render(&mut self) {
        render(&mut self.renderer, 64, SPEAKER);
    }

    fn remove(&mut self, key: u64) {
        self.graph.remove(NodeKey::new(key)).unwrap();
    }
}

#[test]
fn the_first_commit_interrupts_nothing() {
    let (mut graph, _renderer, _) = graph();
    let source = add_constant(&mut graph, 1, 48, 0.25);
    add_speaker(&mut graph, SPEAKER, source);
    assert!(!graph.commit().unwrap().interrupts_sound);
}

#[test]
fn a_commit_without_an_edit_interrupts_nothing() {
    let mut playing = Playing::new();
    assert!(!playing.commit().interrupts_sound);
}

#[test]
fn a_path_no_later_than_the_others_interrupts_nothing() {
    for latency in [0, 8, 48] {
        let mut playing = Playing::new();
        playing.add_source(3, latency);
        assert!(!playing.commit().interrupts_sound, "{latency} frames");
    }
}

#[test]
fn a_later_path_delays_the_wires_beside_it() {
    let mut playing = Playing::new();
    playing.add_source(3, 96);
    assert!(playing.commit().interrupts_sound);
    playing.render();
    // What it was compared with is the graph that runs now.
    playing.add_source(4, 96);
    assert!(!playing.commit().interrupts_sound);
}

#[test]
fn a_later_path_into_another_output_delays_this_one() {
    let mut playing = Playing::new();
    let source = add_constant(&mut playing.graph, 3, 96, 0.125);
    add_speaker(&mut playing.graph, OTHER_SPEAKER, source);
    assert!(playing.commit().interrupts_sound);
}

#[test]
fn a_removed_node_interrupts_also_one_that_nothing_reads() {
    let mut playing = Playing::new();
    add_constant(&mut playing.graph, 3, 0, 0.125);
    assert!(!playing.commit().interrupts_sound);
    playing.render();
    playing.remove(3);
    assert!(playing.commit().interrupts_sound);
}

#[test]
fn a_node_added_again_under_its_key_is_another() {
    let mut playing = Playing::new();
    playing.remove(1);
    let again = add_constant(&mut playing.graph, 1, 0, 0.25);
    let speaker = audio_wire(&playing.graph, 2, SPEAKER);
    let Wire::Audio { to, .. } = speaker else {
        unreachable!("it is an audio wire");
    };
    playing.graph.connect(Wire::audio(again, to)).unwrap();
    assert!(playing.commit().interrupts_sound);
}

#[test]
fn a_removed_audio_wire_interrupts() {
    let mut playing = Playing::new();
    let wire = audio_wire(&playing.graph, 1, SPEAKER);
    playing.graph.disconnect(wire).unwrap();
    assert!(playing.commit().interrupts_sound);
}

#[test]
fn a_removed_event_wire_interrupts_too() {
    let (mut graph, mut renderer, _) = graph_f64(0, 16);
    graph.add(key(1), OncePerBlockSource(5)).unwrap();
    graph.add(key(2), Recorder(event_log())).unwrap();
    let wire = event_wire(&graph, 1, 2);
    graph.connect(wire).unwrap();
    graph.commit().unwrap();
    render_bits(&mut renderer, 16);
    graph.disconnect(wire).unwrap();
    assert!(graph.commit().unwrap().interrupts_sound);
}

/// The renderer goes from the graph it runs to the last one, so that is what is compared.
#[test]
fn a_commit_that_replaces_one_is_compared_with_the_graph_that_runs() {
    // What the replaced one dropped is still dropped.
    let mut playing = Playing::new();
    playing.remove(2);
    let first = playing.commit();
    playing.add_source(3, 0);
    let second = playing.commit();
    assert_eq!(second.replaced, Some(first.generation));
    assert!(first.interrupts_sound && second.interrupts_sound);

    // What only the replaced one delayed never happens.
    let mut playing = Playing::new();
    playing.add_source(3, 96);
    let first = playing.commit();
    playing.remove(3);
    let second = playing.commit();
    assert_eq!(second.replaced, Some(first.generation));
    assert!(first.interrupts_sound && !second.interrupts_sound);

    // Once the first one runs, the second is compared with it.
    let mut playing = Playing::new();
    playing.add_source(3, 96);
    playing.commit();
    playing.render();
    playing.remove(3);
    let second = playing.commit();
    assert_eq!(second.replaced, None);
    assert!(second.interrupts_sound);
}

/// The output delays what is on its way through a wire by exactly the growth, which is what the
/// answer is about.
#[test]
fn the_sound_on_its_way_does_come_out_later() {
    let (mut graph, mut renderer, _) = graph();
    let early = add_constant(&mut graph, 1, 0, 0.25);
    let speaker = add_speaker(&mut graph, SPEAKER, early);
    let late = add_constant(&mut graph, 2, 48, 0.0);
    graph.connect(Wire::audio(late, speaker)).unwrap();
    graph.commit().unwrap();
    // The line of node 1 begins to fill: nothing yet at the output.
    let heard = render(&mut renderer, 32, SPEAKER);
    assert!(heard.iter().all(|&sample| sample == 0.0));
    let later = add_constant(&mut graph, 3, 96, 0.0);
    graph.connect(Wire::audio(later, speaker)).unwrap();
    assert!(graph.commit().unwrap().interrupts_sound);
    let heard = render(&mut renderer, 128, SPEAKER);
    let arrives = heard.iter().position(|&sample| sample != 0.0);
    // Without the third node it would be heard 16 frames into this block.
    assert_eq!(arrives, Some(64));
}
