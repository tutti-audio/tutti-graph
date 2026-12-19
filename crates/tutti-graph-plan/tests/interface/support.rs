//! Graphs for the compiler's tests: the model's diamond and seeded random graphs.

use tutti_buffers::ChannelMap;
use tutti_graph_node::{AudioInput, AudioOutput, Declaration, EventInput, EventOutput, FixedRate};
use tutti_graph_spec::{NodeKey, Operation, Plan, Port, Task, TaskGraph, TaskId, Topology, Wire};
use tutti_units::{Latency, Samples};

pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    pub(crate) fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub(crate) fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }
}

/// An empty graph: structure only.
pub(crate) fn new_graph() -> Topology {
    Topology::new()
}

/// The ports of a node every random graph uses: one audio input and output, one event input and output.
#[derive(Clone, Copy)]
pub(crate) struct Ports {
    pub(crate) audio_in: AudioInput,
    pub(crate) audio_out: AudioOutput,
    pub(crate) event_in: EventInput,
    pub(crate) event_out: EventOutput,
}

pub(crate) fn declaration(latency: usize, map: ChannelMap, events: u32) -> (Declaration, Ports) {
    let declaration = Declaration::builder()
        .latency(Latency::new(Samples::new(latency)).unwrap())
        .audio_input(map)
        .audio_output(map)
        .event_input()
        .event_output(FixedRate::new(events).unwrap())
        .build()
        .unwrap();
    let [audio_in] = declaration.audio_inputs().indices().unwrap();
    let [audio_out] = declaration.audio_outputs().indices().unwrap();
    let [event_in] = declaration.event_inputs().indices().unwrap();
    let [event_out] = declaration.event_outputs().indices().unwrap();
    (
        declaration,
        Ports {
            audio_in,
            audio_out,
            event_in,
            event_out,
        },
    )
}

/// The model's diamond (part 2c): S(1), A(2) latency 64, B(3) latency 256, M(4) and the output Out(5),
/// all stereo, S's event output of capacity 16 wired to M.
pub(crate) fn diamond() -> Topology {
    let map = ChannelMap::STEREO;
    let build = |latency: usize, event_in: bool, event_out: bool| {
        let mut builder = Declaration::builder()
            .latency(Latency::new(Samples::new(latency)).unwrap())
            .audio_output(map);
        if latency > 0 || event_in || !event_out {
            builder = builder.audio_input(map);
        }
        if event_in {
            builder = builder.event_input();
        }
        if event_out {
            builder = builder.event_output(FixedRate::new(16).unwrap());
        }
        builder.build().unwrap()
    };
    let (s, a, b, m) = (
        build(0, false, true),
        build(64, false, false),
        build(256, false, false),
        build(0, true, false),
    );
    let [s_audio] = s.audio_outputs().indices().unwrap();
    let [s_events] = s.event_outputs().indices().unwrap();
    let [a_in] = a.audio_inputs().indices().unwrap();
    let [a_out] = a.audio_outputs().indices().unwrap();
    let [b_in] = b.audio_inputs().indices().unwrap();
    let [b_out] = b.audio_outputs().indices().unwrap();
    let [m_in] = m.audio_inputs().indices().unwrap();
    let [m_out] = m.audio_outputs().indices().unwrap();
    let [m_events] = m.event_inputs().indices().unwrap();
    let mut topology = new_graph();
    for (key, declaration) in [(1u64, s), (2, a), (3, b), (4, m)] {
        topology.add_node(NodeKey::new(key), declaration).unwrap();
    }
    let out = topology.add_output(NodeKey::new(5), map).unwrap();
    let k = NodeKey::new;
    let audio = |from: Port<AudioOutput>, to: Port<AudioInput>| Wire::audio(from, to);
    for wire in [
        audio(Port::new(k(1), s_audio), Port::new(k(2), a_in)),
        audio(Port::new(k(1), s_audio), Port::new(k(3), b_in)),
        audio(Port::new(k(2), a_out), Port::new(k(4), m_in)),
        audio(Port::new(k(3), b_out), Port::new(k(4), m_in)),
        audio(Port::new(k(4), m_out), out),
        Wire::event(Port::new(k(1), s_events), Port::new(k(4), m_events)),
    ] {
        topology.connect(wire).unwrap();
    }
    topology
}

/// A seeded random graph of mono nodes with audio and event wires: `nodes` nodes (keys 1..), `outputs`
/// outputs (keys 1000..), every node wired from up to three earlier ones, latencies from 0 to 200.
pub(crate) fn random_graph(seed: u64, nodes: u64, outputs: u64) -> Topology {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let map = ChannelMap::MONO;
    let mut topology = new_graph();
    let mut ports = Vec::new();
    for key in 1..=nodes {
        let latency = if rng.below(3) == 0 {
            1 + rng.below(200) as usize
        } else {
            0
        };
        let (declaration, p) = declaration(latency, map, 1 + rng.below(4) as u32);
        topology.add_node(NodeKey::new(key), declaration).unwrap();
        ports.push(p);
        if key > 1 && rng.below(6) != 0 {
            let count = 1 + rng.below(3);
            for _ in 0..count {
                let from = 1 + rng.below(key - 1);
                let _ = topology.connect(Wire::audio(
                    Port::new(NodeKey::new(from), ports[from as usize - 1].audio_out),
                    Port::new(NodeKey::new(key), p.audio_in),
                ));
            }
        }
        if key > 1 && rng.below(3) == 0 {
            let from = 1 + rng.below(key - 1);
            let _ = topology.connect(Wire::event(
                Port::new(NodeKey::new(from), ports[from as usize - 1].event_out),
                Port::new(NodeKey::new(key), p.event_in),
            ));
        }
    }
    for o in 0..outputs {
        let key = 1000 + o;
        let input = topology.add_output(NodeKey::new(key), map).unwrap();
        for _ in 0..rng.below(4) {
            let from = 1 + rng.below(nodes);
            let _ = topology.connect(Wire::audio(
                Port::new(NodeKey::new(from), ports[from as usize - 1].audio_out),
                input,
            ));
        }
    }
    topology
}

/// A graph of mixed channel counts: a source of `width` into `pipelines` pipelines that each change width at every
/// hop (mono, stereo or quad, by the seed) and return to `width`, summed into one mixer and an output. Keys: the
/// source 1, the mixer 2, the nodes of pipeline `p` from `10 * (p + 1)`, the output 1000.
pub(crate) fn mixed_graph(seed: u64, pipelines: u64, hops: u64) -> Topology {
    use tutti_graph_node::Declaration as D;
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let maps = [
        ChannelMap::MONO,
        ChannelMap::STEREO,
        ChannelMap::Discrete(tutti_buffers::ChannelCount::QUAD),
    ];
    let width = ChannelMap::STEREO;
    let node = |input: Option<ChannelMap>, output: ChannelMap| {
        let mut builder = D::builder().audio_output(output);
        if let Some(input) = input {
            builder = builder.audio_input(input);
        }
        let declaration = builder.build().unwrap();
        let output_index = declaration.audio_outputs().indices::<1>().unwrap()[0];
        let input_index = input.map(|_| declaration.audio_inputs().indices::<1>().unwrap()[0]);
        (declaration, input_index, output_index)
    };
    let mut topology = new_graph();
    let (source, _, source_out) = node(None, width);
    topology.add_node(NodeKey::new(1), source).unwrap();
    let (mixer, mixer_in, mixer_out) = node(Some(width), width);
    topology.add_node(NodeKey::new(2), mixer).unwrap();
    let out = topology.add_output(NodeKey::new(1000), width).unwrap();
    topology
        .connect(Wire::audio(Port::new(NodeKey::new(2), mixer_out), out))
        .unwrap();
    for p in 0..pipelines {
        let mut from = Port::new(NodeKey::new(1), source_out);
        let mut from_map = width;
        for hop in 0..hops {
            let key = NodeKey::new(10 * (p + 1) + hop);
            let to_map = if hop + 1 == hops {
                width
            } else {
                maps[rng.below(3) as usize]
            };
            let (declaration, input, output) = node(Some(from_map), to_map);
            topology.add_node(key, declaration).unwrap();
            topology
                .connect(Wire::audio(from, Port::new(key, input.unwrap())))
                .unwrap();
            from = Port::new(key, output);
            from_map = to_map;
        }
        topology
            .connect(Wire::audio(
                from,
                Port::new(NodeKey::new(2), mixer_in.unwrap()),
            ))
            .unwrap();
    }
    topology
}

/// What a plan costs, counted off the plan: its arena in planes, its delay lines and delays, and the
/// most tasks on one path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Readings {
    /// The planes of the audio arena.
    pub(crate) audio_arena_planes: usize,
    /// The delay lines, audio and events.
    pub(crate) lines: usize,
    /// The frames of the audio lines over their channels: the sum of length times width.
    pub(crate) audio_line_frames: usize,
    /// The `Delay` operations.
    pub(crate) delays: usize,
    /// The most tasks on one path of the task graph.
    pub(crate) depth: usize,
}

impl Readings {
    pub(crate) fn new(plan: &Plan) -> Self {
        let tasks = &plan.draft().tasks;
        let mut depth = vec![1usize; tasks.len()];
        // Every edge leads to a later task, so one pass from the last task back finds each depth.
        for task in (0..tasks.len()).rev() {
            let after = tasks
                .successors(TaskId::new(task as u32))
                .iter()
                .map(|next| depth[next.index()])
                .max()
                .unwrap_or(0);
            depth[task] = 1 + after;
        }
        Self {
            audio_arena_planes: plan.draft().storage.audio.len as usize,
            lines: plan.audio_lines().len() + plan.event_lines().len(),
            audio_line_frames: plan
                .audio_lines()
                .iter()
                .map(|line| line.length.get() * line.size.count())
                .sum(),
            delays: tasks
                .operations()
                .filter(|(_, operation)| {
                    matches!(
                        operation,
                        Operation::DelayAudio(_) | Operation::DelayEvents(_)
                    )
                })
                .count(),
            depth: depth.into_iter().max().unwrap_or(0),
        }
    }
}

/// `tasks` with the same edges and priorities, each task replaced by what `change` makes of it.
pub(crate) fn rebuild(tasks: &TaskGraph, mut change: impl FnMut(Task) -> Task) -> TaskGraph {
    let mut before = vec![Vec::new(); tasks.len()];
    for (id, _) in tasks.tasks() {
        for &next in tasks.successors(id) {
            before[next.index()].push(id.index());
        }
    }
    TaskGraph::build(|builder| {
        let mut placed = Vec::new();
        for (id, task) in tasks.tasks() {
            let after: Vec<_> = before[id.index()].iter().map(|&at| placed[at]).collect();
            placed.push(builder.push(change(task.clone()), tasks.priority()[id.index()], after));
        }
    })
}

/// The successors of each task of `tasks`, in task order.
pub(crate) fn successor_lists(tasks: &TaskGraph) -> Vec<Vec<TaskId>> {
    tasks
        .tasks()
        .map(|(id, _)| tasks.successors(id).to_vec())
        .collect()
}
