//! Replacing a playing node: one that fades out, and one that a newer version carries on.
//!
//! Run it with `cargo run -p tutti-graph --example replace_a_node`.

use tutti_graph::{
    AudioOutput, ChannelMap, Continuity, Declaration, Generation, Graph, Io, Node, NodeKey,
    Notifiers, Port, PrepareContext, PrepareError, Processor, Renderer, Samples, Wire,
};

/// Writes `level` on its output.
struct Tone {
    level: f32,
    /// How it is removed.
    removal: Removal,
}

enum Removal {
    FadesOut(Samples),
    /// A newer node of the same thing takes over at once.
    CarriedOnBy(Continuity),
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
        match self.removal {
            Removal::FadesOut(length) => declaration.set_fade_out(length),
            Removal::CarriedOnBy(continuity) => declaration.set_continuity(continuity),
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

const NODE: NodeKey = NodeKey::new(1);
const SPEAKER: NodeKey = NodeKey::new(2);

/// Puts `tone` where the node is, wired to the speaker, and commits.
fn play(graph: &mut Graph<f32>, tone: Tone) -> Result<Generation, Box<dyn std::error::Error>> {
    graph.remove(NODE).ok();
    let [out] = graph.add(NODE, tone)?.audio_outputs().indices()?;
    let speaker = graph
        .topology()
        .declaration(SPEAKER)
        .ok_or("no speaker")?
        .audio_inputs()
        .nth(0)
        .ok_or("no input")?;
    graph.connect(Wire::audio(
        Port::new(NODE, out),
        Port::new(SPEAKER, speaker),
    ))?;
    Ok(graph.commit()?)
}

/// One block, in place of a sound card.
fn block(renderer: &mut Renderer<f32>) -> f32 {
    let mut last = 0.0;
    renderer.render(Samples::new(64), |_, _, planes| {
        last = planes.plane(0).last().copied().unwrap_or(0.0);
    });
    last
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let parts = Graph::<f32>::builder().workers(0).build()?;
    let (mut graph, mut renderer) = (parts.graph, parts.renderer);
    graph.add_output(SPEAKER, ChannelMap::MONO)?;

    // An app that waits for commits gets a notification; see `tutti_graph::Notifiers`.
    let (notifiers, _tick) = Notifiers::new();
    let (notifier, _listener) = notifiers.notifier();
    graph.set_commit_notifier(notifier);

    let plugin = Continuity::new();
    let version = |level| Tone {
        level,
        removal: Removal::CarriedOnBy(plugin),
    };
    let fading = Tone {
        level: 1.0,
        removal: Removal::FadesOut(Samples::new(240)),
    };

    play(&mut graph, fading)?;
    println!("plays {}", block(&mut renderer));
    let ticket = play(&mut graph, version(0.5))?;
    while !graph.is_running(ticket) {
        println!("then {}", block(&mut renderer));
        graph.reclaim();
    }
    let running = graph.running();
    println!("the new node plays from frame {}", running.since.get());

    play(&mut graph, version(0.25))?;
    println!("carried on at once: {}", block(&mut renderer));
    Ok(())
}
