//! Replacing a playing node: by another one, and by a newer version of the same thing.
//!
//! Run it with `cargo run -p tutti-graph --example replace_a_node`.

use tutti_graph::{
    AudioOutput, ChannelMap, Continuity, Declaration, Generation, Graph, Io, Node, NodeKey,
    Notifiers, Port, PrepareContext, PrepareError, Processor, Renderer, Samples, Wire,
};

/// Writes `level` on its output.
struct Tone {
    level: f32,
    /// Set for the versions of one thing, so that a newer one carries the older on.
    continuity: Option<Continuity>,
}

struct ToneProcessor {
    out: AudioOutput,
    level: f32,
}

impl Node<f32> for Tone {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        if let Some(continuity) = self.continuity {
            declaration.set_continuity(continuity);
        }
        let level = self.level;
        Ok((declaration, Box::new(ToneProcessor { out, level })))
    }
}

impl Processor<f32> for ToneProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.audio_output(self.out).plane_mut(0).fill(self.level);
    }
}

const TONE_KEY: NodeKey = NodeKey::new(1);
const SPEAKER_KEY: NodeKey = NodeKey::new(2);

/// Puts `tone` where the node is, wired to the speaker, and commits.
fn commit_tone(
    graph: &mut Graph<f32>,
    tone: Tone,
) -> Result<Generation, Box<dyn std::error::Error>> {
    graph.remove(TONE_KEY).ok();
    let [out] = graph.add(TONE_KEY, tone)?.audio_outputs().indices()?;
    let speaker = graph
        .topology()
        .declaration(SPEAKER_KEY)
        .ok_or("no speaker")?
        .audio_inputs()
        .indices::<1>()?[0];
    graph.connect(Wire::audio(
        Port::new(TONE_KEY, out),
        Port::new(SPEAKER_KEY, speaker),
    ))?;
    Ok(graph.commit()?.generation)
}

/// One block, in place of a sound card.
fn render_block(renderer: &mut Renderer<f32>) -> f32 {
    let mut last = 0.0;
    renderer.render(Samples::new(64), |_, _, planes| {
        last = planes.plane(0).last().copied().unwrap_or(0.0);
    });
    last
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().workers(0).build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    graph.add_output(SPEAKER_KEY, ChannelMap::MONO)?;

    // An app that waits for commits gets a notification; see `tutti_graph::Notifiers`.
    let (notifiers, _tick) = Notifiers::new();
    let (notifier, _listener) = notifiers.notifier();
    graph.add_change_notifier(notifier);

    let plugin_continuity = Continuity::new();
    let plugin_version = |level| Tone {
        level,
        continuity: Some(plugin_continuity),
    };
    let unrelated_tone = Tone {
        level: 1.0,
        continuity: None,
    };

    commit_tone(&mut graph, unrelated_tone)?;
    println!("plays {}", render_block(&mut renderer));
    let ticket = commit_tone(&mut graph, plugin_version(0.5))?;
    while !graph.is_running(ticket) {
        println!("then {}", render_block(&mut renderer));
        graph.reclaim();
    }
    let running = graph.running();
    println!("the new node plays from frame {}", running.since.get());

    commit_tone(&mut graph, plugin_version(0.25))?;
    println!("carried on at once: {}", render_block(&mut renderer));
    Ok(())
}
