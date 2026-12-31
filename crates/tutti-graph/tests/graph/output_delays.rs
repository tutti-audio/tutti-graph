//! The delay before an output is in a line of the output's own, which holds what the output's wires
//! summed to: adding or removing a wire leaves the sound of the others as it is.

use tutti_graph::port::AudioSink;
use tutti_graph::{ChannelMap, Graph, Port, Renderer, Wire};

use crate::rig::{
    PremadeNode, add_constant, add_speaker, declaration_with_latency, graph, key, render,
};

/// The output whose sine the tests listen to.
const SPEAKER: u64 = 100;
/// An output beside it, for the latency to come from.
const OTHER_SPEAKER: u64 = 101;
/// The latency the delayed output waits for, in frames.
const LATENCY: usize = 1024;
/// The frames rendered before and after the edit.
const FRAMES: usize = 4096;

/// Sample `frame` of the sine.
fn sine(frame: usize) -> f32 {
    ((frame + 1) as f32 * 0.05).sin()
}

/// A graph in which node 1, a sine, feeds the speaker, and node 2, silent and `LATENCY` frames
/// late, feeds the output `late_into`. With `has_second_wire`, node 3, silent, also feeds the
/// speaker.
struct Listening {
    graph: Graph<f32>,
    renderer: Renderer<f32>,
    speaker: Port<AudioSink>,
}

impl Listening {
    fn new(late_into: u64, has_second_wire: bool) -> Self {
        let (mut graph, renderer, _) = graph();
        let mut declaration = declaration_with_latency(0);
        let out = declaration.audio_output(ChannelMap::MONO);
        let mut frame = 0;
        let node = PremadeNode::new(declaration, move |io| {
            let (_, mut outputs) = io.audio();
            for sample in outputs.get_mut(out).plane_mut(0) {
                *sample = sine(frame);
                frame += 1;
            }
        });
        graph.add(key(1), node).unwrap();
        let speaker = add_speaker(&mut graph, SPEAKER, Port::new(key(1), out));
        let late = add_constant(&mut graph, 2, LATENCY, 0.0);
        if late_into == SPEAKER {
            graph.connect(Wire::audio(late, speaker)).unwrap();
        } else {
            add_speaker(&mut graph, late_into, late);
        }
        let speaker = Port::new(speaker.node, speaker.index.into());
        let mut listening = Self {
            graph,
            renderer,
            speaker,
        };
        if has_second_wire {
            listening.add_silent_wire();
        }
        listening
    }

    fn add_silent_wire(&mut self) {
        let source = add_constant(&mut self.graph, 3, 0, 0.0);
        self.graph
            .connect(Wire::audio(source, self.speaker))
            .unwrap();
    }

    /// Commits, renders, edits, commits and renders: returns the frames heard after the edit that
    /// are not the sine `delay` frames late, and what the second commit answered.
    fn frames_wrong_after(mut self, delay: usize, edit: impl FnOnce(&mut Self)) -> (usize, bool) {
        self.graph.commit().unwrap();
        render(&mut self.renderer, FRAMES, SPEAKER);
        edit(&mut self);
        let commit = self.graph.commit().unwrap();
        let heard = render(&mut self.renderer, FRAMES, SPEAKER);
        assert_eq!(heard.len(), FRAMES);
        let wrong = heard
            .iter()
            .enumerate()
            .filter(|&(i, &sample)| (sample - sine(FRAMES - delay + i)).abs() > 1e-6)
            .count();
        (wrong, commit.interrupts_sound)
    }

    fn remove_silent_wire(&mut self) {
        self.graph.remove(key(3)).unwrap();
    }
}

#[test]
fn a_wire_added_to_an_output_with_no_delay_leaves_its_sine_whole() {
    let listening = Listening::new(SPEAKER, false);
    let heard = listening.frames_wrong_after(LATENCY, Listening::add_silent_wire);
    assert_eq!(heard, (0, false));
}

#[test]
fn a_second_wire_into_a_delayed_output_leaves_its_sine_whole() {
    let listening = Listening::new(OTHER_SPEAKER, false);
    let heard = listening.frames_wrong_after(LATENCY, Listening::add_silent_wire);
    assert_eq!(heard, (0, false));
}

#[test]
fn a_third_wire_into_a_delayed_output_leaves_its_sine_whole() {
    let mut listening = Listening::new(OTHER_SPEAKER, true);
    listening.graph.commit().unwrap();
    let heard = listening.frames_wrong_after(LATENCY, |listening| {
        let source = add_constant(&mut listening.graph, 4, 0, 0.0);
        listening
            .graph
            .connect(Wire::audio(source, listening.speaker))
            .unwrap();
    });
    assert_eq!(heard, (0, false));
}

/// The commit still answers `true`: a wire is gone, whatever it brought.
#[test]
fn a_delayed_output_left_with_one_wire_keeps_its_sine_whole() {
    let listening = Listening::new(OTHER_SPEAKER, true);
    let heard = listening.frames_wrong_after(LATENCY, Listening::remove_silent_wire);
    assert_eq!(heard, (0, true));
}

/// The line goes on playing what it was given, then what it is given now.
#[test]
fn a_delayed_output_given_another_wire_for_its_one_plays_the_old_tail_first() {
    let mut listening = Listening::new(OTHER_SPEAKER, false);
    listening.graph.commit().unwrap();
    render(&mut listening.renderer, FRAMES, SPEAKER);
    let source = add_constant(&mut listening.graph, 3, 0, -1.0);
    listening.graph.remove(key(1)).unwrap();
    listening
        .graph
        .connect(Wire::audio(source, listening.speaker))
        .unwrap();
    assert!(listening.graph.commit().unwrap().interrupts_sound);
    let heard = render(&mut listening.renderer, FRAMES, SPEAKER);
    for (i, &sample) in heard.iter().enumerate() {
        let expected = if i < LATENCY {
            sine(FRAMES - LATENCY + i)
        } else {
            -1.0
        };
        assert!((sample - expected).abs() < 1e-6, "frame {i}: {sample}");
    }
}

/// Its line holds nothing from before it was added, though another output of the same source is
/// delayed as long.
#[test]
fn a_new_delayed_output_is_silent_for_its_delay() {
    const NEW: u64 = 102;
    let mut listening = Listening::new(OTHER_SPEAKER, false);
    listening.graph.commit().unwrap();
    render(&mut listening.renderer, FRAMES, SPEAKER);
    let sine_source = listening
        .graph
        .topology()
        .audio_sources(listening.speaker)
        .next()
        .unwrap();
    add_speaker(&mut listening.graph, NEW, sine_source);
    assert!(!listening.graph.commit().unwrap().interrupts_sound);
    let heard = render(&mut listening.renderer, FRAMES, NEW);
    for (i, &sample) in heard.iter().enumerate() {
        let expected = if i < LATENCY {
            0.0
        } else {
            sine(FRAMES - LATENCY + i)
        };
        assert!((sample - expected).abs() < 1e-6, "frame {i}: {sample}");
    }
}
