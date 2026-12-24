//! Nodes made of closures, and a graph to put them in.

use std::collections::BTreeMap;
use tutti_graph::AudioOutput;
use tutti_graph::LogDrain;
use tutti_graph::port::{AudioSink, AudioSource, EventSink, EventSource};
use tutti_graph::{
    AudioInput, ChannelMap, Declaration, Float, Graph, Io, MaxBlock, Node, NodeKey, Port,
    PrepareContext, PrepareError, Processor, RenderConfig, RenderMode, Renderer, Wire,
};
use tutti_graph::{Latency, Samples};

/// The largest block of every test graph.
pub(crate) const BLOCK: usize = 16;

/// `frames` as a largest block.
pub(crate) fn max_block(frames: usize) -> MaxBlock {
    MaxBlock::new(Samples::new(frames)).unwrap()
}

pub(crate) fn config() -> RenderConfig {
    RenderConfig::new(
        RenderConfig::DEFAULT_SAMPLE_RATE,
        max_block(BLOCK),
        RenderMode::Realtime,
    )
}

/// A graph, its renderer and its drain, with no worker.
pub(crate) fn graph() -> (Graph<f32>, Renderer<f32>, LogDrain) {
    let parts = Graph::<f32>::builder()
        .max_block(max_block(BLOCK))
        .workers(0)
        .build()
        .unwrap();
    (parts.graph, parts.renderer, parts.log)
}

/// A declaration of `latency` frames, to be given ports.
pub(crate) fn declaration_with_latency(latency: usize) -> Declaration {
    let mut declaration = Declaration::new();
    declaration.set_latency(Latency::new(Samples::new(latency)).unwrap());
    declaration
}

/// A processor made of a closure.
pub(crate) struct FnProcessor<P>(pub(crate) P);

impl<P: FnMut(&mut Io<'_, '_, f32>) + Send> Processor<f32> for FnProcessor<P> {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        (self.0)(io);
    }
}

/// A node whose `prepare` returns a declaration and a processor made before it, once.
pub(crate) struct PremadeNode(Option<(Declaration, Box<dyn Processor<f32>>)>);

impl PremadeNode {
    pub(crate) fn new(
        declaration: Declaration,
        processor: impl FnMut(&mut Io<'_, '_, f32>) + Send + 'static,
    ) -> Box<Self> {
        Box::new(Self(Some((declaration, Box::new(FnProcessor(processor))))))
    }
}

impl Node<f32> for PremadeNode {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        self.0
            .take()
            .ok_or_else(|| PrepareError::failed("the node was prepared before"))
    }
}

/// Adds under `key` a mono source of `latency` frames that writes `value` on every frame.
pub(crate) fn add_constant(
    graph: &mut Graph<f32>,
    key: u64,
    latency: usize,
    value: f32,
) -> Port<AudioOutput> {
    let mut declaration = declaration_with_latency(latency);
    let out = declaration.audio_output(ChannelMap::MONO);
    let key = NodeKey::new(key);
    graph
        .add(
            key,
            PremadeNode::new(declaration, move |io| {
                let (_, mut outputs) = io.audio();
                outputs.get_mut(out).plane_mut(0).fill(value);
            }),
        )
        .unwrap();
    Port::new(key, out)
}

/// Wires `from` to a new mono output under `key`, and returns the output's port.
pub(crate) fn add_speaker<F: Float>(
    graph: &mut Graph<F>,
    key: u64,
    from: Port<impl Into<AudioSource>>,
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
    let parts = Graph::<f64>::builder()
        .max_block(self::max_block(max_block))
        .workers(workers)
        .build()
        .unwrap();
    (parts.graph, parts.renderer, parts.log)
}

/// The key a test names node `n` by.
pub(crate) fn key(number: u64) -> NodeKey {
    NodeKey::new(number)
}

/// The bits of channel 0 of every output after one render call, by output key.
pub(crate) type Bits = BTreeMap<u64, Vec<u64>>;

/// Renders `frames` frames and returns the bits of channel 0 of every output.
pub(crate) fn render_bits(renderer: &mut Renderer<f64>, frames: usize) -> Bits {
    let mut outputs = Bits::new();
    renderer.render(Samples::new(frames), |_, output, planes| {
        outputs.insert(
            output.get(),
            planes.plane(0).iter().map(|x| x.to_bits()).collect(),
        );
    });
    outputs
}

/// The declaration of the node or output `n`.
pub(crate) fn declaration_of<F: Float>(graph: &Graph<F>, number: u64) -> &Declaration {
    graph.topology().declaration(key(number)).unwrap()
}

/// The port an audio wire leaves `key` by: its one output, else its one in-place port.
pub(crate) fn audio_source(key: NodeKey, declaration: &Declaration) -> Port<AudioSource> {
    match declaration.audio_outputs().indices::<1>() {
        Ok([out]) => Port::new(key, out.into()),
        Err(_) => {
            let [port] = declaration.audio_in_places().indices().unwrap();
            Port::new(key, port.into())
        }
    }
}

/// The port an audio wire enters `key` by: its one input, else its one in-place port.
pub(crate) fn audio_sink(key: NodeKey, declaration: &Declaration) -> Port<AudioSink> {
    match declaration.audio_inputs().indices::<1>() {
        Ok([input]) => Port::new(key, input.into()),
        Err(_) => {
            let [port] = declaration.audio_in_places().indices().unwrap();
            Port::new(key, port.into())
        }
    }
}

/// The port an event wire leaves `key` by: its one output, else its one in-place port.
pub(crate) fn event_source(key: NodeKey, declaration: &Declaration) -> Port<EventSource> {
    match declaration.event_outputs().indices::<1>() {
        Ok([out]) => Port::new(key, out.into()),
        Err(_) => {
            let [port] = declaration.event_in_places().indices().unwrap();
            Port::new(key, port.into())
        }
    }
}

/// The port an event wire enters `key` by: its one input, else its one in-place port.
pub(crate) fn event_sink(key: NodeKey, declaration: &Declaration) -> Port<EventSink> {
    match declaration.event_inputs().indices::<1>() {
        Ok([input]) => Port::new(key, input.into()),
        Err(_) => {
            let [port] = declaration.event_in_places().indices().unwrap();
            Port::new(key, port.into())
        }
    }
}

/// A xorshift generator: the seed fixes every figure a random test draws.
pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A number in `0..n`.
    pub(crate) fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// The wire from the audio of node `from` to the audio input of node or output `to`.
pub(crate) fn audio_wire<F: Float>(graph: &Graph<F>, from: u64, to: u64) -> Wire {
    Wire::audio(
        audio_source(key(from), declaration_of(graph, from)),
        audio_sink(key(to), declaration_of(graph, to)),
    )
}

/// The wire from the events of node `from` to the events of node `to`.
pub(crate) fn event_wire<F: Float>(graph: &Graph<F>, from: u64, to: u64) -> Wire {
    Wire::event(
        event_source(key(from), declaration_of(graph, from)),
        event_sink(key(to), declaration_of(graph, to)),
    )
}
