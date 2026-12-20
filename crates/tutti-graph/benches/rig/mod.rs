//! The graphs the benches build: bench-local nodes, the shapes of graph and a rig that owns both halves.
#![allow(dead_code, reason = "each bench uses part of the rig")]

use criterion::Criterion;
use std::time::Duration;
use tutti_graph::Latency;
use tutti_graph::{
    AudioInput, AudioOutput, ChannelMap, Declaration, EventInput, EventOutput, FixedRate, Graph,
    Io, LogDrain, MaxBlock, Node, NodeKey, Port, PrepareError, Processor, RelativeRate,
    RenderConfig, Renderer, Samples, Timed, Ump, Wire,
};

/// The workers each bench measures.
pub(crate) const WORKERS: [usize; 3] = [0, 1, 3];

/// The criterion settings every bench takes: short enough that the suite takes minutes.
pub(crate) fn criterion() -> Criterion {
    Criterion::default()
        .sample_size(30)
        .warm_up_time(Duration::from_millis(500))
        .measurement_time(Duration::from_secs(2))
        .noise_threshold(0.03)
}

/// Events a source pushes per block.
const EVENTS_PER_BLOCK: u32 = 4;

/// Events a source pushes per block in the event-delay graph.
const DENSE_EVENTS: u32 = 8;

/// The latency, in frames, of the slow gain in the event-delay graph.
const DELAY_FRAMES: usize = 4096;

/// The latency of the quick gain in the event-taps graph.
const SHORT_DELAY_FRAMES: usize = 512;

/// The seed of every random graph.
const SEED: u64 = 0x0005_EED0_F71B;

fn latency(frames: usize) -> Latency {
    Latency::new(Samples::new(frames)).unwrap()
}

// ------------------------------------------------------------------ nodes

/// A mono source writing a constant.
struct Constant(f32);
struct ConstantProcessor(f32, AudioOutput);

impl Node<f32> for Constant {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let declaration = Declaration::builder()
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [out] = declaration.audio_outputs().indices()?;
        Ok((declaration, Box::new(ConstantProcessor(self.0, out))))
    }
}

impl Processor<f32> for ConstantProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let (_, mut outputs) = io.audio();
        outputs.get_mut(self.1).plane_mut(0).fill(self.0);
    }
}

/// A mono source that is silent every other block, half of the sources starting silent.
struct Gated {
    value: f32,
    silent: bool,
}
struct GatedProcessor {
    value: f32,
    silent: bool,
    out: AudioOutput,
}

impl Node<f32> for Gated {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let declaration = Declaration::builder()
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [out] = declaration.audio_outputs().indices()?;
        Ok((
            declaration,
            Box::new(GatedProcessor {
                value: self.value,
                silent: self.silent,
                out,
            }),
        ))
    }
}

impl Processor<f32> for GatedProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        self.silent = !self.silent;
        if self.silent {
            io.silence_audio_output(self.out);
        } else {
            let (_, mut outputs) = io.audio();
            outputs.get_mut(self.out).plane_mut(0).fill(self.value);
        }
    }
}

/// A mono gain, the graph's sum of its input's wires being its mix. A nonzero `latency` is declared
/// only, so the graph builds delay lines for the wires that run beside it.
struct Gain {
    gain: f32,
    latency: usize,
}
struct GainProcessor {
    gain: f32,
    input: AudioInput,
    out: AudioOutput,
}

impl Node<f32> for Gain {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let declaration = Declaration::builder()
            .latency(latency(self.latency))
            .audio_input(ChannelMap::MONO)
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [input] = declaration.audio_inputs().indices()?;
        let [out] = declaration.audio_outputs().indices()?;
        let gain = self.gain;
        Ok((declaration, Box::new(GainProcessor { gain, input, out })))
    }
}

impl Processor<f32> for GainProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let mut block = io.audio_block(self.input, self.out);
        let (input, mut out) = block.split();
        for (y, x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            *y = self.gain * *x;
        }
    }
}

/// A source of `EVENTS_PER_BLOCK` events in every block.
type EventSource = EventsPerBlock<EVENTS_PER_BLOCK>;

/// A source of `N` events in every block.
struct EventsPerBlock<const N: u32> {}
struct EventSourceProcessor<const N: u32>(EventOutput);

impl<const N: u32> Node<f32> for EventsPerBlock<N> {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let declaration = Declaration::builder()
            .event_output(FixedRate::new(N).unwrap())
            .build()?;
        let [out] = declaration.event_outputs().indices()?;
        Ok((declaration, Box::new(EventSourceProcessor::<N>(out))))
    }
}

impl<const N: u32> Processor<f32> for EventSourceProcessor<N> {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let frames = io.block_frames().get();
        let mut out = io.event_output(self.0);
        for k in 0..N as usize {
            let value = Ump::masked([0x2090_3c64 + k as u32, 0, 0, 0]);
            let _ = out.push(Timed {
                offset: Samples::new(k * frames / N as usize),
                value,
            });
        }
    }
}

/// A gain that also passes its events on. Its event output's rate is its input's.
struct Relay {
    latency: usize,
}
struct RelayProcessor {
    input: AudioInput,
    out: AudioOutput,
    events_in: EventInput,
    events_out: EventOutput,
}

impl Node<f32> for Relay {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let first = Declaration::builder()
            .latency(latency(self.latency))
            .audio_input(ChannelMap::MONO)
            .audio_output(ChannelMap::MONO)
            .event_input();
        let [events_in] = first.clone().build()?.event_inputs().indices()?;
        let declaration = first
            .event_output(RelativeRate::new(FixedRate::ZERO).plus(events_in, 1))
            .build()?;
        let [input] = declaration.audio_inputs().indices()?;
        let [out] = declaration.audio_outputs().indices()?;
        let [events_out] = declaration.event_outputs().indices()?;
        Ok((
            declaration,
            Box::new(RelayProcessor {
                input,
                out,
                events_in,
                events_out,
            }),
        ))
    }
}

impl Processor<f32> for RelayProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        {
            let mut block = io.audio_block(self.input, self.out);
            let (input, mut out) = block.split();
            out.plane_mut(0).copy_from_slice(input.plane(0));
        }
        let mut events = [Timed {
            offset: Samples::ZERO,
            value: Ump::masked([0x2090_0000, 0, 0, 0]),
        }; 16];
        let mut count = 0;
        for event in io.event_input(self.events_in).iter().take(events.len()) {
            events[count] = Timed {
                offset: event.offset,
                value: *event.value,
            };
            count += 1;
        }
        let mut out = io.event_output(self.events_out);
        for event in &events[..count] {
            let _ = out.push(*event);
        }
    }
}

// ------------------------------------------------------------------ graphs

/// The shape of a graph.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Shape {
    /// A source, then gains, then the output.
    Chain,
    /// Sources summed by the graph into one gain, then the output.
    Mixer,
    /// A random acyclic graph of sources and gains.
    Dag,
    /// A random acyclic graph with event wires and nodes of latency, so the graph builds delay lines.
    DagEvents,
    /// Sources that are silent every other block, each through a gain, summed by one gain.
    Gated,
    /// Event sources read by relays beside a gain of a long latency, so each event wire is a long
    /// delay line holding many events, read by several relays.
    EventDelay,
    /// Like `EventDelay`, with a second gain of a shorter latency beside the slow one, so a delay
    /// of the same list reads far from its oldest event.
    EventTaps,
}

impl Shape {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Shape::Chain => "chain",
            Shape::Mixer => "mixer",
            Shape::Dag => "dag",
            Shape::DagEvents => "dag_events",
            Shape::Gated => "gated",
            Shape::EventDelay => "event_delay",
            Shape::EventTaps => "event_taps",
        }
    }
}

/// A xorshift generator.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// What the builder remembers of a node it added.
struct Added {
    audio_out: Option<Port<AudioOutput>>,
    audio_in: Option<Port<AudioInput>>,
    event_out: Option<Port<EventOutput>>,
    event_in: Option<Port<EventInput>>,
}

/// The one port of a kind a declaration lists, if it lists exactly one.
fn port<P, E>(key: NodeKey, indices: Result<[P; 1], E>) -> Option<Port<P>> {
    indices.ok().map(|[index]| Port::new(key, index))
}

/// Both halves of a graph built to a shape, committed and rendered a few blocks.
pub(crate) struct Rig {
    pub(crate) graph: Graph<f32>,
    pub(crate) renderer: Renderer<f32>,
    _log: LogDrain,
    frames: usize,
    /// The audio wires of the graph, any of which an edit may remove.
    wires: Vec<Wire>,
    /// The wire the edits toggle, and whether it is connected.
    toggled: usize,
    connected: bool,
}

const OUTPUTS: usize = 4;
const OUTPUT_KEY: u64 = 1_000_000;

impl Rig {
    /// A graph of about `nodes` nodes in `shape`, for blocks of `frames` frames and `workers` workers; the first commit is
    /// adopted and a few blocks are rendered.
    pub(crate) fn new(shape: Shape, nodes: usize, frames: usize, workers: usize) -> Self {
        let parts = Graph::<f32>::builder()
            .max_block(MaxBlock::new(Samples::new(frames)).unwrap())
            .workers(workers)
            .build()
            .unwrap();
        let mut rig = Rig {
            graph: parts.graph,
            renderer: parts.renderer,
            _log: parts.log,
            frames,
            wires: Vec::new(),
            toggled: 0,
            connected: true,
        };
        match shape {
            Shape::Chain => rig.chain(nodes),
            Shape::Mixer => rig.mixer(nodes),
            Shape::Dag => rig.dag(nodes, false),
            Shape::DagEvents => rig.dag(nodes, true),
            Shape::Gated => rig.gated(nodes),
            Shape::EventDelay => rig.event_delay(nodes, false),
            Shape::EventTaps => rig.event_delay(nodes, true),
        }
        // A wire in the middle of the graph is the one the edits toggle.
        rig.toggled = rig.wires.len() / 2;
        rig.graph.commit().unwrap();
        for _ in 0..4 {
            rig.render();
        }
        rig.graph.reclaim();
        rig
    }

    /// Renders one block.
    pub(crate) fn render(&mut self) {
        self.renderer
            .render(Samples::new(self.frames), |_, _, planes| {
                std::hint::black_box(planes.plane(0));
            });
    }

    /// Toggles the one wire the edits own: removes it when it is there, adds it back when it is not.
    pub(crate) fn edit(&mut self) {
        let wire = self.wires[self.toggled];
        if self.connected {
            assert!(self.graph.disconnect(wire).unwrap());
        } else {
            self.graph.connect(wire).unwrap();
        }
        self.connected = !self.connected;
    }

    fn add(&mut self, key: u64, node: impl Node<f32> + 'static) -> Added {
        let key = NodeKey::new(key);
        let declaration = self
            .graph
            .add(key, node)
            .map_err(|e| e.to_string())
            .unwrap();
        Added {
            audio_out: port(key, declaration.audio_outputs().indices()),
            audio_in: port(key, declaration.audio_inputs().indices()),
            event_out: port(key, declaration.event_outputs().indices()),
            event_in: port(key, declaration.event_inputs().indices()),
        }
    }

    fn output(&mut self, key: u64) -> Port<AudioInput> {
        self.graph
            .add_output(NodeKey::new(key), ChannelMap::MONO)
            .unwrap()
    }

    fn wire(&mut self, from: Port<AudioOutput>, to: Port<AudioInput>) {
        let wire = Wire::audio(from, to);
        self.graph.connect(wire).unwrap();
        self.wires.push(wire);
    }

    fn chain(&mut self, nodes: usize) {
        let output = self.output(OUTPUT_KEY);
        let mut last = self.add(0, Constant(0.5)).audio_out.unwrap();
        for key in 1..nodes as u64 {
            let node = self.add(
                key,
                Gain {
                    gain: 0.999,
                    latency: 0,
                },
            );
            self.wire(last, node.audio_in.unwrap());
            last = node.audio_out.unwrap();
        }
        self.wire(last, output);
    }

    fn mixer(&mut self, nodes: usize) {
        let output = self.output(OUTPUT_KEY);
        let mix = self.add(
            0,
            Gain {
                gain: 1.0 / nodes as f32,
                latency: 0,
            },
        );
        for key in 1..nodes as u64 {
            let source = self.add(key, Constant(key as f32 * 1e-3));
            self.wire(source.audio_out.unwrap(), mix.audio_in.unwrap());
        }
        self.wire(mix.audio_out.unwrap(), output);
    }

    fn gated(&mut self, nodes: usize) {
        let output = self.output(OUTPUT_KEY);
        let mix = self.add(
            0,
            Gain {
                gain: 2.0 / nodes as f32,
                latency: 0,
            },
        );
        for key in 0..(nodes.saturating_sub(1) / 2) as u64 {
            let source = self.add(
                1 + 2 * key,
                Gated {
                    value: 0.01 * (1 + key % 7) as f32,
                    silent: key % 2 == 0,
                },
            );
            let gain = self.add(
                2 + 2 * key,
                Gain {
                    gain: 0.9,
                    latency: 0,
                },
            );
            self.wire(source.audio_out.unwrap(), gain.audio_in.unwrap());
            self.wire(gain.audio_out.unwrap(), mix.audio_in.unwrap());
        }
        self.wire(mix.audio_out.unwrap(), output);
    }

    fn event_delay(&mut self, nodes: usize, short_taps: bool) {
        let output = self.output(OUTPUT_KEY);
        let mut key = 0;
        let mut next = || {
            key += 1;
            key
        };
        for _ in 0..(nodes / 6).max(1) {
            let events = self.add(next(), EventsPerBlock::<DENSE_EVENTS> {});
            let constant = self.add(next(), Constant(0.1));
            let slow = self.add(
                next(),
                Gain {
                    gain: 0.9,
                    latency: DELAY_FRAMES,
                },
            );
            self.wire(constant.audio_out.unwrap(), slow.audio_in.unwrap());
            let quick = short_taps.then(|| {
                let quick = self.add(
                    next(),
                    Gain {
                        gain: 0.9,
                        latency: SHORT_DELAY_FRAMES,
                    },
                );
                self.wire(constant.audio_out.unwrap(), quick.audio_in.unwrap());
                quick
            });
            for tap in 0..3 {
                let relay = self.add(next(), Relay { latency: 0 });
                let gain = match &quick {
                    Some(quick) if tap > 0 => quick,
                    _ => &slow,
                };
                self.wire(gain.audio_out.unwrap(), relay.audio_in.unwrap());
                let wire = Wire::event(events.event_out.unwrap(), relay.event_in.unwrap());
                self.graph.connect(wire).unwrap();
                self.wire(relay.audio_out.unwrap(), output);
            }
        }
    }

    fn dag(&mut self, nodes: usize, events: bool) {
        let mut rng = Rng(SEED);
        let outputs: Vec<_> = (0..OUTPUTS)
            .map(|o| self.output(OUTPUT_KEY + o as u64))
            .collect();
        let mut added: Vec<Added> = Vec::with_capacity(nodes);
        let mut consumed = vec![false; nodes];
        // Nodes with an audio output / an event output, by index into `added`.
        let mut audio: Vec<usize> = Vec::new();
        let mut eventful: Vec<usize> = Vec::new();
        for key in 0..nodes {
            let roll = rng.below(100);
            let node = if key == 0 || roll < 10 {
                self.add(key as u64, Constant(0.01 * (1 + key % 7) as f32))
            } else if events && roll < 15 {
                self.add(key as u64, EventSource {})
            } else if events && roll < 40 && !eventful.is_empty() {
                let latency = if rng.below(2) == 0 {
                    0
                } else {
                    1 + rng.below(100)
                };
                self.add(key as u64, Relay { latency })
            } else {
                let latency = if events && roll < 55 {
                    1 + rng.below(200)
                } else {
                    0
                };
                self.add(key as u64, Gain { gain: 0.9, latency })
            };
            let index = added.len();
            if let Some(input) = node.audio_in {
                let count = 1 + rng.below(3);
                let mut chosen: Vec<usize> =
                    (0..count).map(|_| audio[rng.below(audio.len())]).collect();
                chosen.sort_unstable();
                chosen.dedup();
                for source in chosen {
                    consumed[source] = true;
                    self.wire(added[source].audio_out.unwrap(), input);
                }
            }
            if let Some(input) = node.event_in {
                let source = &added[eventful[rng.below(eventful.len())]];
                let wire = Wire::event(source.event_out.unwrap(), input);
                self.graph.connect(wire).unwrap();
            }
            if node.audio_out.is_some() {
                audio.push(index);
            }
            if node.event_out.is_some() {
                eventful.push(index);
            }
            added.push(node);
        }
        // What nothing reads goes to an output, which sums it.
        for (index, node) in added.iter().enumerate() {
            if let (false, Some(out)) = (consumed[index], node.audio_out) {
                self.wire(out, outputs[index % OUTPUTS]);
            }
        }
    }
}
