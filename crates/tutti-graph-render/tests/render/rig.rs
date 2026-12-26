//! A graph built on the public API: a topology, its nodes' states, the memory and the renderer.

use std::collections::BTreeMap;
use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_graph_memory::Memory;
use tutti_graph_node::{AudioInput, AudioSink, AudioSource, EventSink, EventSource};
use tutti_graph_node::{Declaration, Io, Processor, RenderConfig, RenderMode};
use tutti_graph_plan::{Weights, compile};
use tutti_graph_pool::ThreadPoolBuilder;
use tutti_graph_render::{
    Control, Instance, LineStorage, LogDrain, NodeHandle, NodeMetrics, NodeState, Renderer,
};
use tutti_graph_spec::{NodeKey, Port, Topology, Wire};
use tutti_rt_log::{LevelFilter, Record};
use tutti_rt_seqlock::Generation;
use tutti_units::Samples;

/// The largest block of every rig.
pub(crate) const BLOCK: usize = 16;

/// A processor made of a closure.
pub(crate) struct FnProcessor<P>(pub(crate) P);

impl<P: FnMut(&mut Io<'_, '_, f32>) + Send> Processor<f32> for FnProcessor<P> {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        (self.0)(io);
    }
}

pub(crate) struct Rig {
    pub(crate) topology: Topology,
    nodes: BTreeMap<NodeKey, NodeHandle<f32>>,
    pub(crate) metrics: BTreeMap<NodeKey, NodeMetrics>,
    memory: Memory,
    lines: LineStorage<f32>,
    pub(crate) renderer: Renderer<f32>,
    pub(crate) control: Control<f32>,
    log: LogDrain,
    generation: Generation,
}

pub(crate) fn config() -> RenderConfig {
    RenderConfig::new(
        RenderConfig::DEFAULT_SAMPLE_RATE,
        MaxBlock::new(Samples::new(BLOCK)).unwrap(),
        RenderMode::Realtime,
    )
}

impl Rig {
    /// A rig whose pool has `workers` threads besides the caller.
    pub(crate) fn new(workers: usize) -> Self {
        Self::with_config(workers, config())
    }

    /// A rig whose pool has `workers` threads besides the caller, rendering with `config`.
    pub(crate) fn with_config(workers: usize, config: RenderConfig) -> Self {
        // Each worker runs on a std thread until the pool, which the renderer owns, is dropped.
        let pool = ThreadPoolBuilder::new()
            .workers(workers)
            .spawn_handler(|worker| {
                std::thread::Builder::new()
                    .name(worker.name())
                    .spawn(move || worker.run())
                    .map(drop)
            })
            .build()
            .unwrap();
        let (renderer, control, log) = Renderer::new(pool, config, 64);
        log.set_max_level(LevelFilter::TRACE);
        Self {
            topology: Topology::new(),
            nodes: BTreeMap::new(),
            metrics: BTreeMap::new(),
            memory: Memory::new(),
            lines: LineStorage::new(),
            renderer,
            control,
            log,
            generation: Generation::new(0),
        }
    }

    pub(crate) fn add(
        &mut self,
        key: u64,
        declaration: Declaration,
        processor: impl Processor<f32> + 'static,
    ) -> NodeKey {
        let key = NodeKey::new(key);
        let (state, metrics) = NodeState::new(Box::new(processor), &declaration);
        self.topology.add_node(key, declaration).unwrap();
        self.nodes.insert(key, state.into_handle());
        self.metrics.insert(key, metrics);
        key
    }

    pub(crate) fn output(&mut self, key: u64, map: ChannelMap) -> Port<AudioInput> {
        self.topology.add_output(NodeKey::new(key), map).unwrap()
    }

    pub(crate) fn connect_audio<S: Into<AudioSource>, K: Into<AudioSink>>(
        &mut self,
        from: Port<S>,
        to: Port<K>,
    ) {
        self.topology.connect(Wire::audio(from, to)).unwrap();
    }

    pub(crate) fn connect_event<S: Into<EventSource>, K: Into<EventSink>>(
        &mut self,
        from: Port<S>,
        to: Port<K>,
    ) {
        self.topology.connect(Wire::event(from, to)).unwrap();
    }

    /// Compiles the topology and sends its instance; frees what the renderer gave back.
    pub(crate) fn commit(&mut self) -> Generation {
        self.commit_with(&tutti_graph_spec::Lifetimes::new())
    }

    /// As [`commit`](Self::commit), with the wires `lifetimes` states.
    pub(crate) fn commit_with(&mut self, lifetimes: &tutti_graph_spec::Lifetimes) -> Generation {
        self.free_returned();
        let instance = self.build(lifetimes);
        let generation = instance.generation();
        assert!(
            self.control.send(Box::new(instance)).is_ok(),
            "the last instance was adopted"
        );
        generation
    }

    /// Compiles the topology with the wires `lifetimes` states and builds its instance, unsent.
    pub(crate) fn build(&mut self, lifetimes: &tutti_graph_spec::Lifetimes) -> Instance<f32> {
        self.generation = self.generation.next();
        let generation = self.generation;
        let plan = compile(&self.topology, lifetimes, &Weights::default()).unwrap();
        Instance::new(
            plan,
            &self.control,
            &self.nodes,
            &mut self.lines,
            &mut self.memory,
            generation,
        )
        .unwrap()
    }

    /// Renders `frames` frames and returns each output's frames, channel by channel, by key.
    pub(crate) fn render(&mut self, frames: usize) -> BTreeMap<NodeKey, Vec<Vec<f32>>> {
        let mut seen: BTreeMap<NodeKey, Vec<Vec<f32>>> = BTreeMap::new();
        self.renderer
            .render(Samples::new(frames), |_, key, planes| {
                let channels = seen
                    .entry(key)
                    .or_insert_with(|| vec![Vec::new(); planes.channels().count()]);
                for (channel, plane) in channels.iter_mut().zip(planes.iter()) {
                    channel.extend_from_slice(plane);
                }
            });
        seen
    }

    /// Renders `frames` frames inside `assert_no_alloc`, with no output read.
    pub(crate) fn render_without_allocating(&mut self, frames: usize) {
        let renderer = &mut self.renderer;
        assert_no_alloc::assert_no_alloc(|| renderer.render(Samples::new(frames), |_, _, _| {}));
    }

    /// Every record waiting in the drain.
    pub(crate) fn records(&mut self) -> Vec<Record> {
        let mut records = Vec::new();
        records.extend(self.log.try_iter());
        records
    }

    pub(crate) fn node_metrics(&self, key: NodeKey) -> &NodeMetrics {
        &self.metrics[&key]
    }
}

/// A declaration of no latency and no ports.
pub(crate) fn empty_declaration() -> tutti_graph_node::Declaration {
    let mut declaration = Declaration::new();
    declaration.set_latency(tutti_units::Latency::new(Samples::ZERO).unwrap());
    declaration
}

/// The value a ramp source writes at frame `frame` of channel `channel`.
pub(crate) fn ramp<F: Float>(frame: u64, channel: usize) -> F {
    F::from_f32((frame as f32) + 1000.0 * channel as f32)
}

impl Rig {
    /// The rig's delay lines.
    pub(crate) fn lines(&self) -> &LineStorage<f32> {
        &self.lines
    }

    /// The rig's memory.
    pub(crate) fn memory(&mut self) -> &mut Memory {
        &mut self.memory
    }

    /// Frees every instance the renderer gave back.
    pub(crate) fn free_returned(&mut self) {
        while let Some(old) = self.control.take_back() {
            old.free(&mut self.memory).unwrap();
        }
        self.lines.reclaim(&mut self.memory).unwrap();
    }

    /// The instance of the topology as it is, built against the rig's memory.
    pub(crate) fn instance(&mut self) -> Result<Instance<f32>, tutti_graph_render::BuildError> {
        let plan = compile(
            &self.topology,
            &tutti_graph_spec::Lifetimes::new(),
            &Weights::default(),
        )
        .unwrap();
        Instance::new(
            plan,
            &self.control,
            &self.nodes,
            &mut self.lines,
            &mut self.memory,
            Generation::new(0),
        )
    }
}

impl Rig {
    /// Removes the node `key` and its state; a node added again with that key is a new node.
    pub(crate) fn remove(&mut self, key: NodeKey) {
        self.topology.remove(key).unwrap();
        self.nodes.remove(&key);
        self.metrics.remove(&key);
    }
}

impl Rig {
    /// The renderer's metrics.
    pub(crate) fn renderer_metrics(&self) -> &tutti_graph_render::Metrics {
        self.control.metrics()
    }
}

impl Rig {
    /// Drops the state of node `key` and keeps the node in the topology.
    pub(crate) fn forget_state(&mut self, key: NodeKey) {
        self.nodes.remove(&key);
    }
}

impl Rig {
    /// Gives node `key` a new state, with empty rate windows, and keeps the node in the topology.
    pub(crate) fn renew_state(
        &mut self,
        key: NodeKey,
        declaration: &Declaration,
        processor: impl Processor<f32> + 'static,
    ) {
        let (state, metrics) = NodeState::new(Box::new(processor), declaration);
        self.nodes.insert(key, state.into_handle());
        self.metrics.insert(key, metrics);
    }
}

impl Rig {
    /// Renders `frames` frames, lending each output to `outputs`.
    pub(crate) fn render_with(
        &mut self,
        frames: usize,
        outputs: impl FnMut(Samples, NodeKey, tutti_buffers::Planes<'_, f32>),
    ) {
        self.renderer.render(Samples::new(frames), outputs);
    }
}
