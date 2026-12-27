//! A removed node that asked for it fades to silence before the commit that removes it is taken.

use assert_no_alloc::assert_no_alloc;
use tutti_graph::{
    AudioOutput, ChannelMap, CommitError, Continuity, Declaration, Graph, Io, Latency, MaxBlock,
    Node, NodeKey, Port, PrepareContext, PrepareError, Processor, Renderer, Samples, Wire,
};

const BLOCK: usize = 16;
const FADE: usize = 40;

/// Writes `level` on its output.
#[derive(Clone, Copy)]
struct Tone {
    level: f32,
    fade: usize,
    latency: usize,
    continuity: Option<Continuity>,
}

struct ToneProcessor {
    level: f32,
    out: AudioOutput,
}

impl Node<f32> for Tone {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        declaration.set_latency(Latency::new(Samples::new(self.latency)).unwrap());
        if self.fade > 0 {
            declaration.set_fade_out(Samples::new(self.fade));
        }
        if let Some(continuity) = self.continuity {
            declaration.set_continuity(continuity);
        }
        let processor = ToneProcessor {
            level: self.level,
            out,
        };
        Ok((declaration, Box::new(processor)))
    }
}

impl Processor<f32> for ToneProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.audio_output(self.out).plane_mut(0).fill(self.level);
    }
}

const fn tone(level: f32, fade: usize) -> Tone {
    Tone {
        level,
        fade,
        latency: 0,
        continuity: None,
    }
}

fn graph() -> (Graph<f32>, Renderer<f32>) {
    let parts = Graph::<f32>::builder()
        .max_block(MaxBlock::new(Samples::new(BLOCK)).unwrap())
        .workers(0)
        .build()
        .unwrap();
    (parts.graph, parts.renderer)
}

/// Adds `node` under `key`, wired to an output of its own, `100 + key`.
fn add(graph: &mut Graph<f32>, key: u64, node: Tone) {
    let (node_key, out) = (NodeKey::new(key), NodeKey::new(100 + key));
    graph.add(node_key, node).unwrap();
    if graph.topology().declaration(out).is_none() {
        graph.add_output(out, ChannelMap::MONO).unwrap();
    }
    let source = graph.topology().declaration(node_key).unwrap();
    let sink = graph.topology().declaration(out).unwrap();
    let wire = Wire::audio(
        Port::new(node_key, source.audio_outputs().nth(0).unwrap()),
        Port::new(out, sink.audio_inputs().nth(0).unwrap()),
    );
    graph.connect(wire).unwrap();
}

/// The samples of the output of node `key` over `blocks` blocks.
fn play(renderer: &mut Renderer<f32>, key: u64, blocks: usize) -> Vec<f32> {
    let mut samples = Vec::with_capacity(blocks * BLOCK);
    for _ in 0..blocks {
        assert_no_alloc(|| {
            renderer.render(Samples::new(BLOCK), |_, output, planes| {
                if output == NodeKey::new(100 + key) {
                    samples.extend_from_slice(planes.plane(0));
                }
            });
        });
    }
    samples
}

/// The ramp from 1.0 over `FADE` frames, then silence, `frames` long.
fn ramp(frames: usize) -> Vec<f32> {
    (1..=frames)
        .map(|frame| FADE.saturating_sub(frame) as f32 / FADE as f32)
        .collect()
}

#[test]
fn a_removed_node_fades_out_and_the_commit_is_taken_after_it() {
    let (mut graph, mut renderer) = graph();
    add(&mut graph, 1, tone(1.0, FADE));
    add(&mut graph, 2, tone(0.5, 0));
    graph.commit().unwrap();
    play(&mut renderer, 1, 2);

    graph.remove(NodeKey::new(1)).unwrap();
    let ticket = graph.commit().unwrap();
    let samples = play(&mut renderer, 1, 3);
    assert_eq!(samples, ramp(3 * BLOCK));
    assert!(!graph.running().generation.has_reached(ticket));
    let after = play(&mut renderer, 2, 1);
    assert_eq!(after, [0.5; BLOCK]);
    let running = graph.running();
    assert_eq!(running.generation, ticket);
    assert_eq!(running.since.get(), 5 * BLOCK as u64);
}

#[test]
fn a_node_replaced_under_its_key_fades_before_the_new_one_is_heard() {
    let (mut graph, mut renderer) = graph();
    add(&mut graph, 1, tone(1.0, FADE));
    graph.commit().unwrap();
    play(&mut renderer, 1, 1);
    graph.remove(NodeKey::new(1)).unwrap();
    add(&mut graph, 1, tone(0.25, FADE));
    graph.commit().unwrap();
    let samples = play(&mut renderer, 1, 5);
    assert_eq!(samples[..3 * BLOCK], ramp(3 * BLOCK));
    assert_eq!(samples[3 * BLOCK..], [0.25; 2 * BLOCK]);
}

#[test]
fn a_node_carried_on_and_a_node_without_a_fade_are_not_faded() {
    let thing = Continuity::new();
    let carried = |level| Tone {
        continuity: Some(thing),
        ..tone(level, FADE)
    };
    for (old, new) in [(carried(1.0), carried(0.25)), (tone(1.0, 0), tone(0.25, 0))] {
        let (mut graph, mut renderer) = graph();
        add(&mut graph, 1, old);
        graph.commit().unwrap();
        play(&mut renderer, 1, 1);
        graph.remove(NodeKey::new(1)).unwrap();
        add(&mut graph, 1, new);
        graph.commit().unwrap();
        assert_eq!(play(&mut renderer, 1, 1), [0.25; BLOCK]);
    }
}

/// The ramp goes on through the delay that aligns the node with a late one.
#[test]
fn the_end_of_the_ramp_comes_out_of_the_delay_lines() {
    let (mut graph, mut renderer) = graph();
    let late = Tone {
        latency: 20,
        ..tone(0.0, 0)
    };
    // Both feed one output node, so the tone is delayed by 20 frames.
    add(&mut graph, 1, tone(1.0, FADE));
    add(&mut graph, 2, late);
    graph.commit().unwrap();
    play(&mut renderer, 1, 4);
    graph.remove(NodeKey::new(1)).unwrap();
    graph.commit().unwrap();
    let samples = play(&mut renderer, 1, 4);
    assert_eq!(samples[..20], [1.0; 20]);
    assert_eq!(samples[20..], ramp(4 * BLOCK - 20));
}

#[test]
fn one_more_commit_is_taken_while_nodes_fade() {
    let (mut graph, mut renderer) = graph();
    add(&mut graph, 1, tone(1.0, FADE));
    graph.commit().unwrap();
    play(&mut renderer, 1, 1);
    graph.remove(NodeKey::new(1)).unwrap();
    graph.commit().unwrap();
    play(&mut renderer, 1, 1);
    graph.reclaim();
    add(&mut graph, 2, tone(0.5, FADE));
    let second = graph.commit().unwrap();
    add(&mut graph, 3, tone(0.5, FADE));
    assert!(matches!(graph.commit(), Err(CommitError::InFlight)));
    let samples = play(&mut renderer, 1, 2);
    assert_eq!(samples, ramp(3 * BLOCK)[BLOCK..]);
    play(&mut renderer, 2, 2);
    assert_eq!(graph.running().generation, second);
    graph.commit().unwrap();
    assert_eq!(play(&mut renderer, 3, 2)[BLOCK..], [0.5; BLOCK]);
}

#[test]
fn a_renderer_dropped_while_nodes_fade_gives_everything_back() {
    let (mut graph, mut renderer) = graph();
    for round in 0..3 {
        add(&mut graph, round, tone(1.0, FADE));
        graph.commit().unwrap();
        play(&mut renderer, round, 4);
        graph.reclaim();
        graph.remove(NodeKey::new(round)).unwrap();
    }
    graph.commit().unwrap();
    play(&mut renderer, 0, 1);
    drop(renderer);
    graph.reclaim();
    drop(graph);
}
