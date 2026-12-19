//! Nodes made of closures, and a graph to put them in.

use tutti_graph::LogDrain;
use tutti_graph::{
    AudioInput, ChannelMap, Declaration, Graph, Io, MaxBlock, Node, NodeKey, Port, PrepareError,
    Processor, RenderConfig, Renderer, Wire,
};
use tutti_graph::{AudioOutput, DeclarationBuilder};
use tutti_graph::{Latency, SampleRate, Samples};

/// The largest block of every test graph.
pub(crate) const BLOCK: usize = 16;

pub(crate) fn config() -> RenderConfig {
    RenderConfig::new(
        SampleRate::HZ_48000,
        MaxBlock::new(Samples::new(BLOCK)).unwrap(),
    )
}

/// A graph, its renderer and its drain, with no worker.
pub(crate) fn graph() -> (Graph<f32>, Renderer<f32>, LogDrain) {
    Graph::<f32>::builder().workers(0).build(config()).unwrap()
}

/// A declaration of `latency` frames, to be given ports.
pub(crate) fn declare(latency: usize) -> DeclarationBuilder {
    Declaration::new(Latency::new(Samples::new(latency)).unwrap())
}

/// A processor made of a closure.
pub(crate) struct FnProcessor<P>(pub(crate) P);

impl<P: FnMut(&mut Io<'_, '_, f32>) + Send> Processor<f32> for FnProcessor<P> {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        (self.0)(io);
    }
}

/// A node whose `prepare` returns a declaration and a processor made before it, once.
pub(crate) struct Prepared(Option<(Declaration, Box<dyn Processor<f32>>)>);

impl Prepared {
    pub(crate) fn new(
        declaration: Declaration,
        processor: impl FnMut(&mut Io<'_, '_, f32>) + Send + 'static,
    ) -> Box<Self> {
        Box::new(Self(Some((declaration, Box::new(FnProcessor(processor))))))
    }
}

impl Node<f32> for Prepared {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        self.0
            .take()
            .ok_or_else(|| PrepareError::failed("the node was prepared before"))
    }
}

/// Adds under `key` a mono source of `latency` frames that writes `value` on every frame.
pub(crate) fn constant(
    graph: &mut Graph<f32>,
    key: u64,
    latency: usize,
    value: f32,
) -> Port<AudioOutput> {
    let declaration = declare(latency)
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    let key = NodeKey::new(key);
    graph
        .add(
            key,
            Prepared::new(declaration, move |io| {
                let (_, mut outputs) = io.audio();
                outputs.get_mut(out).plane_mut(0).fill(value);
            }),
        )
        .unwrap();
    Port::new(key, out)
}

/// Wires `from` to a new mono output under `key`, and returns the output's port.
pub(crate) fn speaker(
    graph: &mut Graph<f32>,
    key: u64,
    from: Port<AudioOutput>,
) -> Port<AudioInput> {
    let output = graph
        .add_output(NodeKey::new(key), ChannelMap::MONO)
        .unwrap();
    graph.connect(Wire::audio(from, output)).unwrap();
    output
}

/// Renders `frames` frames and returns channel 0 of the output `key`; empty when it has none.
pub(crate) fn render(renderer: &mut Renderer<f32>, frames: usize, key: u64) -> Vec<f32> {
    let mut heard = Vec::new();
    renderer.render(Samples::new(frames), |_, output, planes| {
        if output == NodeKey::new(key) {
            heard.extend_from_slice(planes.plane(0));
        }
    });
    heard
}

/// A graph over `f64` for blocks of at most `max_block` frames, with `workers` workers the graph
/// starts, its renderer and its drain.
pub(crate) fn graph_f64(workers: usize, max_block: usize) -> (Graph<f64>, Renderer<f64>, LogDrain) {
    let config = RenderConfig::new(
        SampleRate::HZ_48000,
        MaxBlock::new(Samples::new(max_block)).unwrap(),
    );
    Graph::<f64>::builder()
        .workers(workers)
        .build(config)
        .unwrap()
}
