//! The diamond of the model (`model.md`, part 2c), and its draft, built by hand.
//!
//! ```text
//!            +--> A (latency 64)  --+
//!   S (1) ---+                      +--> M (4) --> Out (5)
//!            +--> B (latency 256) --+      ^
//!   S's events -------------------------- -+
//! ```
//!
//! Arrivals: `S`, `A` and `B` 0, `M` and `Out` 256, so the alignment is 256. The wire from `A` waits
//! 192 frames and the event wire from `S` 256. The maximum block is 128 frames, so the event line
//! holds `16 * (ceil(256 / 128) + 1) = 48` events; the draft records its size as the capacity of `S`, 16, which is also
//! the size of its delay. The tasks are the chains `S`, `A`, `B` and `M` with `Out`.

use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, EventInput, EventOutput, FixedRate, Rate,
};
use tutti_graph_spec::{
    AudioLineSource, AudioSignal, Delay, Draft, EventSignal, GraphOutput, Input, NodeCall, NodeKey,
    Operation, Plan, Port, PortValues, Priority, Program, Storage, Sum, Task, TaskGraph, TaskId,
    Topology, ValueId, ValueLayout, ValueSizes, Wire,
};
use tutti_units::{Latency, Samples};

/// Ten seconds at the highest rate, in frames: the long wait a fixture builds.
pub(crate) const LONG: usize = 10 * 192_000;

pub(crate) const S: NodeKey = NodeKey::new(1);
pub(crate) const A: NodeKey = NodeKey::new(2);
pub(crate) const B: NodeKey = NodeKey::new(3);
pub(crate) const M: NodeKey = NodeKey::new(4);
pub(crate) const OUT: NodeKey = NodeKey::new(5);

/// The task graph of `tasks` whose edges are `edges` (task positions, from the one that runs first, to a later one), with a
/// priority that lists the tasks in order.
pub(crate) fn task_graph(tasks: Vec<Task>, edges: &[(u32, u32)]) -> TaskGraph {
    let count = tasks.len();
    TaskGraph::build(|builder| {
        let mut placed = Vec::new();
        for (position, task) in tasks.into_iter().enumerate() {
            let after: Vec<_> = edges
                .iter()
                .filter(|&&(_, to)| to as usize == position)
                .map(|&(from, _)| placed[from as usize])
                .collect();
            let priority = Priority::new((count - position) as u32);
            placed.push(builder.push(task, priority, after));
        }
    })
}

/// The task graph of tasks in `stages`, level by level: every task of a stage precedes every task of the next.
pub(crate) fn layered_task_graph(stages: Vec<Vec<Task>>) -> TaskGraph {
    let mut edges = Vec::new();
    let mut first = 0u32;
    let mut tasks = Vec::new();
    for pair in stages.windows(2) {
        let next = first + pair[0].len() as u32;
        for from in first..next {
            for to in next..next + pair[1].len() as u32 {
                edges.push((from, to));
            }
        }
        first = next;
    }
    for stage in stages {
        tasks.extend(stage);
    }
    task_graph(tasks, &edges)
}

/// An arena in which value `i` is at `offsets[i]` and the arena is `len` long.
pub(crate) fn audio_arena(
    len: u32,
    offsets: impl IntoIterator<Item = u32>,
) -> ValueLayout<AudioSignal> {
    ValueLayout::new(len, offsets)
}

pub(crate) fn audio_value(id: u32) -> ValueId<AudioSignal> {
    ValueId::new(id)
}

pub(crate) fn event_value(id: u32) -> ValueId<EventSignal> {
    ValueId::new(id)
}

fn stereo() -> ChannelCount {
    ChannelCount::STEREO
}

/// The ports of the diamond's nodes.
pub(crate) struct Ports {
    pub(crate) s_audio: AudioOutput,
    pub(crate) s_events: EventOutput,
    pub(crate) a_in: AudioInput,
    pub(crate) a_out: AudioOutput,
    pub(crate) b_in: AudioInput,
    pub(crate) b_out: AudioOutput,
    pub(crate) m_in: AudioInput,
    pub(crate) m_out: AudioOutput,
    pub(crate) m_events: EventInput,
    pub(crate) out_in: AudioInput,
}

impl Ports {
    pub(crate) fn wire(&self, name: &str) -> Wire {
        let audio = |from: Port<AudioOutput>, to: Port<AudioInput>| Wire::audio(from, to);
        match name {
            "w1" => audio(Port::new(S, self.s_audio), Port::new(A, self.a_in)),
            "w2" => audio(Port::new(S, self.s_audio), Port::new(B, self.b_in)),
            "w3" => audio(Port::new(A, self.a_out), Port::new(M, self.m_in)),
            "w4" => audio(Port::new(B, self.b_out), Port::new(M, self.m_in)),
            "w5" => Wire::event(Port::new(S, self.s_events), Port::new(M, self.m_events)),
            "w6" => audio(Port::new(M, self.m_out), Port::new(OUT, self.out_in)),
            _ => panic!("no wire {name}"),
        }
    }
}

/// The graph of the diamond and its ports.
pub(crate) fn diamond_graph() -> (Topology, Ports) {
    let map = ChannelMap::STEREO;
    let mut source = Declaration::new();
    source.audio_output(map);
    source.event_output(FixedRate::new(16).unwrap());
    let path = |latency: usize| {
        let mut declaration = Declaration::new();
        declaration.set_latency(Latency::new(Samples::new(latency)).unwrap());
        declaration.audio_input(map);
        declaration.audio_output(map);
        declaration
    };
    let mut declaration = Declaration::new();
    declaration.audio_input(map);
    declaration.event_input();
    declaration.audio_output(map);
    let [s_audio] = source.audio_outputs().indices().unwrap();
    let [s_events] = source.event_outputs().indices().unwrap();
    let (a, b) = (path(64), path(256));
    let [a_in] = a.audio_inputs().indices().unwrap();
    let [a_out] = a.audio_outputs().indices().unwrap();
    let [b_in] = b.audio_inputs().indices().unwrap();
    let [b_out] = b.audio_outputs().indices().unwrap();
    let [m_in] = declaration.audio_inputs().indices().unwrap();
    let [m_out] = declaration.audio_outputs().indices().unwrap();
    let [m_events] = declaration.event_inputs().indices().unwrap();
    let mut topology = Topology::new();
    topology.add_node(S, source).unwrap();
    topology.add_node(A, a).unwrap();
    topology.add_node(B, b).unwrap();
    topology.add_node(M, declaration).unwrap();
    let out_in = topology.add_output(OUT, map).unwrap().index;
    let ports = Ports {
        s_audio,
        s_events,
        a_in,
        a_out,
        b_in,
        b_out,
        m_in,
        m_out,
        m_events,
        out_in,
    };
    for name in ["w1", "w2", "w3", "w4", "w5", "w6"] {
        topology.connect(ports.wire(name)).unwrap();
    }
    (topology, ports)
}

fn node_call(
    node: NodeKey,
    audio_inputs: Vec<Input<AudioSignal>>,
    audio_outputs: Vec<u32>,
    event_inputs: Vec<Input<EventSignal>>,
    event_outputs: Vec<u32>,
) -> Operation {
    Operation::Call(NodeCall::new(
        node,
        PortValues::new(audio_inputs, audio_outputs.into_iter().map(audio_value), []),
        PortValues::new(event_inputs, event_outputs.into_iter().map(event_value), []),
    ))
}

/// The draft of the diamond, as `model.md` part 2c lists it.
///
/// Audio values: `a0` the output of `S`, `a1` of `A`, `a2` of `B`, `a3` the delay of 192 frames on the line
/// of `A`, `a4` the sum of `a3` and `a2`, `a5` the output of `M`. Event values: `e0` the events of `S`,
/// `e1` the delay of 256 frames on the line of `S`.
pub(crate) fn diamond() -> (Topology, Draft) {
    let (topology, ports) = diamond_graph();
    let v = |id| Input::Value(audio_value(id));
    let tasks = layered_task_graph(vec![
        vec![Task::new(
            S,
            [node_call(S, vec![], vec![0], vec![], vec![0])],
        )],
        vec![
            Task::new(A, [node_call(A, vec![v(0)], vec![1], vec![], vec![])]),
            Task::new(B, [node_call(B, vec![v(0)], vec![2], vec![], vec![])]),
        ],
        vec![Task::new(
            M,
            [
                Operation::DelayAudio(Delay {
                    line: AudioLineSource::Source(Port::new(A, ports.a_out).to_end()),
                    length: Samples::new(192),
                    generations: (),
                    output: audio_value(3),
                }),
                Operation::DelayEvents(Delay {
                    line: Port::new(S, ports.s_events).to_end(),
                    length: Samples::new(256),
                    generations: tutti_graph_spec::GenerationRange::ALL,
                    output: event_value(1),
                }),
                Operation::SumAudio(Sum {
                    port: Port::new(M, ports.m_in).to_end(),
                    inputs: [audio_value(3), audio_value(2)].into(),
                    output: audio_value(4),
                }),
                node_call(
                    M,
                    vec![v(4)],
                    vec![5],
                    vec![Input::Value(event_value(1))],
                    vec![],
                ),
            ],
        )],
    ]);
    let program = Program::new(
        ValueSizes::new([stereo(); 6]),
        ValueSizes::new([16, 16].map(Rate::new)),
        [GraphOutput {
            node: OUT,
            value: v(5),
        }],
    );
    // Six stereo values of two planes in four places; the two event values, 16 slots each, lie side by side.
    let storage = Storage::new(
        audio_arena(8, [0, 2, 4, 0, 2, 6]),
        ValueLayout::new(32, [0, 16]),
    );
    let draft = Draft::new(program, tasks, storage);
    (topology, draft)
}

/// The tasks of a draft laid out in stages, as lists of operations, to be edited and put back with [`layers_of`].
pub(crate) type Layers = Vec<Vec<(NodeKey, Vec<Operation>)>>;

/// The tasks of `draft` as `layers` of the stages `stages_of_tasks` gives: stage by stage, every task of a
/// stage before every task of the next. A draft built by [`layered`] is read back as it was made.
pub(crate) fn stages_of(draft: &Draft) -> Layers {
    let tasks = &draft.tasks;
    let mut level = vec![0usize; tasks.len()];
    for (task, _) in tasks.tasks() {
        for &next in tasks.successors(task) {
            level[next.index()] = level[next.index()].max(level[task.index()] + 1);
        }
    }
    let stages = level.iter().max().map_or(0, |top| top + 1);
    let mut layers: Layers = vec![Vec::new(); stages];
    for (task, items) in tasks.tasks() {
        layers[level[task.index()]].push((items.head, items.operations.to_vec()));
    }
    layers
}

/// The task graph that holds `layers`, stage by stage.
pub(crate) fn task_graph_of_stages(layers: Layers) -> TaskGraph {
    layered_task_graph(
        layers
            .into_iter()
            .filter(|stage| !stage.is_empty())
            .map(|stage| {
                stage
                    .into_iter()
                    .map(|(source, operations)| Task::new(source, operations))
                    .collect()
            })
            .collect(),
    )
}

/// Edits the tasks of `draft` through `edit`, which sees them as stages of lists of operations.
pub(crate) fn edit_stages(draft: &mut Draft, edit: impl FnOnce(&mut Layers)) {
    let mut layers = stages_of(draft);
    edit(&mut layers);
    draft.tasks = task_graph_of_stages(layers);
}

/// Puts `layers` in the tasks of `draft`, as [`edit_stages`] does.
pub(crate) fn set_stages(draft: &mut Draft, layers: Layers) {
    edit_stages(draft, |stages| *stages = layers);
}

/// The error `verify` gives for the diamond's draft after `mutate`.
pub(crate) fn refuse(mutate: impl FnOnce(&mut Draft)) -> tutti_graph_spec::VerifyError {
    let (topology, mut draft) = diamond();
    mutate(&mut draft);
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err()
}

pub(crate) const P: NodeKey = NodeKey::new(1);
pub(crate) const Q: NodeKey = NodeKey::new(2);
pub(crate) const L: NodeKey = NodeKey::new(3);
pub(crate) const O1: NodeKey = NodeKey::new(11);
pub(crate) const O2: NodeKey = NodeKey::new(12);
pub(crate) const O3: NodeKey = NodeKey::new(13);
pub(crate) const O4: NodeKey = NodeKey::new(14);

/// The line sources of the second fixture.
pub(crate) struct OutputLines {
    /// The line of the sum at the input of `O3`, which has one wire.
    pub(crate) after_one: AudioLineSource,
    /// The line of the sum at the input of `O1`, which has two wires.
    pub(crate) after_sum: AudioLineSource,
}

/// Four outputs of mono nodes, in one graph, to show how each is delayed to the alignment:
///
/// ```text
///   P --+--> L (latency 200) --> O2     arrival 200, no delay
///       |
///       +--> O1 <-- Q                   two wires, arrival 0: one delay after the sum
///       |
///       +--> O3                         one wire, arrival 0: one delay after a sum of it alone
///   O4                                  no wire: silence
/// ```
///
/// The alignment is 200. Audio values: `a0` of `P`, `a1` of `Q`, `a2` of `L`, `a3` the sum of `a0`
/// and `a1`, `a4` the delay of 200 frames on the line of that sum, `a5` the sum of `a0` alone at `O3`, `a6`
/// the delay of 200 on the line of that sum.
pub(crate) fn outputs() -> (Topology, Draft, OutputLines) {
    let mono = ChannelMap::MONO;
    let width = ChannelCount::MONO;
    let source = || {
        let mut declaration = Declaration::new();
        declaration.audio_output(mono);
        declaration
    };
    let mut declaration = Declaration::new();
    declaration.set_latency(Latency::new(Samples::new(200)).unwrap());
    declaration.audio_input(mono);
    declaration.audio_output(mono);
    let [p_out] = source().audio_outputs().indices().unwrap();
    let [q_out] = source().audio_outputs().indices().unwrap();
    let [l_in] = declaration.audio_inputs().indices().unwrap();
    let [l_out] = declaration.audio_outputs().indices().unwrap();
    let mut topology = Topology::new();
    topology.add_node(P, source()).unwrap();
    topology.add_node(Q, source()).unwrap();
    topology.add_node(L, declaration).unwrap();
    let o1 = topology.add_output(O1, mono).unwrap();
    let o2 = topology.add_output(O2, mono).unwrap();
    let o3 = topology.add_output(O3, mono).unwrap();
    let _o4 = topology.add_output(O4, mono).unwrap();
    let audio = |from: Port<AudioOutput>, to: Port<AudioInput>| Wire::audio(from, to);
    let p = Port::new(P, p_out);
    for wire in [
        audio(p, Port::new(L, l_in)),
        audio(p, o1),
        audio(Port::new(Q, q_out), o1),
        audio(Port::new(L, l_out), o2),
        audio(p, o3),
    ] {
        topology.connect(wire).unwrap();
    }
    let lines = OutputLines {
        after_one: AudioLineSource::Output(o3.node),
        after_sum: AudioLineSource::Output(o1.node),
    };
    let v = |id| Input::Value(audio_value(id));
    let no_events = || (Vec::<Input<EventSignal>>::new(), Vec::new());
    let node_call = |node, inputs: Vec<Input<AudioSignal>>, outputs: Vec<u32>| {
        let (event_inputs, event_outputs) = no_events();
        node_call(node, inputs, outputs, event_inputs, event_outputs)
    };
    let tasks = layered_task_graph(vec![
        vec![
            Task::new(P, [node_call(P, vec![], vec![0])]),
            Task::new(Q, [node_call(Q, vec![], vec![1])]),
        ],
        vec![
            Task::new(L, [node_call(L, vec![v(0)], vec![2])]),
            Task::new(
                O1,
                [
                    Operation::SumAudio(Sum {
                        port: o1.to_end(),
                        inputs: [audio_value(0), audio_value(1)].into(),
                        output: audio_value(3),
                    }),
                    Operation::DelayAudio(Delay {
                        line: lines.after_sum,
                        length: Samples::new(200),
                        generations: (),
                        output: audio_value(4),
                    }),
                ],
            ),
            Task::new(
                O3,
                [
                    Operation::SumAudio(Sum {
                        port: o3.to_end(),
                        inputs: [audio_value(0)].into(),
                        output: audio_value(5),
                    }),
                    Operation::DelayAudio(Delay {
                        line: lines.after_one,
                        length: Samples::new(200),
                        generations: (),
                        output: audio_value(6),
                    }),
                ],
            ),
        ],
    ]);
    let program = Program::new(
        ValueSizes::new([width; 7]),
        ValueSizes::new([]),
        [
            GraphOutput {
                node: O1,
                value: v(4),
            },
            GraphOutput {
                node: O2,
                value: v(2),
            },
            GraphOutput {
                node: O3,
                value: v(6),
            },
            GraphOutput {
                node: O4,
                value: Input::Silence(width),
            },
        ],
    );
    // Seven mono values of one plane, each in a place of its own.
    let storage = Storage::new(
        audio_arena(7, [0, 1, 2, 3, 4, 5, 6]),
        ValueLayout::new(0, []),
    );
    let draft = Draft::new(program, tasks, storage);
    (topology, draft, lines)
}

/// A source `X` whose latency is the whole budget and a source `Y` with none, both into a mixer `M`
/// and an output: the wire from `Y` waits `length` frames on a line of `Y`. With `length` the budget
/// the draft is a plan.
pub(crate) fn long_wait_draft(length: usize) -> (Topology, Draft) {
    let mono = ChannelMap::MONO;
    let width = ChannelCount::MONO;
    let (x, y, m, o) = (
        NodeKey::new(1),
        NodeKey::new(2),
        NodeKey::new(3),
        NodeKey::new(4),
    );
    let latency = Latency::new(Samples::new(LONG)).unwrap();
    let source = |latency| {
        let mut declaration = Declaration::new();
        declaration.set_latency(latency);
        declaration.audio_output(mono);
        declaration
    };
    let mut declaration = Declaration::new();
    declaration.audio_input(mono);
    declaration.audio_output(mono);
    let [x_out] = source(latency).audio_outputs().indices().unwrap();
    let [y_out] = source(Latency::ZERO).audio_outputs().indices().unwrap();
    let [m_in] = declaration.audio_inputs().indices().unwrap();
    let [m_out] = declaration.audio_outputs().indices().unwrap();
    let mut topology = Topology::new();
    topology.add_node(x, source(latency)).unwrap();
    topology.add_node(y, source(Latency::ZERO)).unwrap();
    topology.add_node(m, declaration).unwrap();
    let o_in = topology.add_output(o, mono).unwrap();
    let audio = |from: Port<AudioOutput>, to: Port<AudioInput>| Wire::audio(from, to);
    topology
        .connect(audio(Port::new(x, x_out), Port::new(m, m_in)))
        .unwrap();
    topology
        .connect(audio(Port::new(y, y_out), Port::new(m, m_in)))
        .unwrap();
    topology.connect(audio(Port::new(m, m_out), o_in)).unwrap();
    let line = AudioLineSource::Source(Port::new(y, y_out).to_end());
    let v = |id| Input::Value(audio_value(id));
    let node_call = |node, inputs: Vec<Input<AudioSignal>>, outputs: Vec<u32>| {
        node_call(node, inputs, outputs, vec![], vec![])
    };
    let tasks = layered_task_graph(vec![
        vec![
            Task::new(x, [node_call(x, vec![], vec![0])]),
            Task::new(y, [node_call(y, vec![], vec![1])]),
        ],
        vec![Task::new(
            m,
            [
                Operation::DelayAudio(Delay {
                    line,
                    length: Samples::new(length),
                    generations: (),
                    output: audio_value(2),
                }),
                Operation::SumAudio(Sum {
                    port: Port::new(m, m_in).to_end(),
                    inputs: [audio_value(0), audio_value(2)].into(),
                    output: audio_value(3),
                }),
                node_call(m, vec![v(3)], vec![4]),
            ],
        )],
    ]);
    let program = Program::new(
        ValueSizes::new([width; 5]),
        ValueSizes::new([]),
        [GraphOutput {
            node: o,
            value: v(4),
        }],
    );
    let storage = Storage::new(audio_arena(5, [0, 1, 2, 3, 4]), ValueLayout::new(0, []));
    (topology, Draft::new(program, tasks, storage))
}

/// A node with one input and one output of `map`.
pub(crate) fn pass_through(map: ChannelMap) -> (Declaration, AudioInput, AudioOutput) {
    let mut declaration = Declaration::new();
    let input = declaration.audio_input(map);
    let output = declaration.audio_output(map);
    (declaration, input, output)
}

pub(crate) const X: NodeKey = NodeKey::new(1);
pub(crate) const Y: NodeKey = NodeKey::new(2);
pub(crate) const TWIN: NodeKey = NodeKey::new(3);

/// Two mono sources `X` and `Y` wired into both of the two input ports of one node `TWIN`: two ports with
/// the same wires' sources, so two sums that add the same two values. Values: `a0` of `X`, `a1` of `Y`,
/// `a2` and `a3` the sums for the first and the second port.
pub(crate) fn twin_sums() -> (Topology, Draft) {
    let mono = ChannelMap::MONO;
    let width = ChannelCount::MONO;
    let source = || {
        let mut declaration = Declaration::new();
        declaration.audio_output(mono);
        declaration
    };
    let mut declaration = Declaration::new();
    declaration.audio_input(mono);
    declaration.audio_input(mono);
    let [x_out] = source().audio_outputs().indices().unwrap();
    let [y_out] = source().audio_outputs().indices().unwrap();
    let [first, second] = declaration.audio_inputs().indices().unwrap();
    let mut topology = Topology::new();
    topology.add_node(X, source()).unwrap();
    topology.add_node(Y, source()).unwrap();
    topology.add_node(TWIN, declaration).unwrap();
    for (node, out) in [(X, x_out), (Y, y_out)] {
        for input in [first, second] {
            topology
                .connect(Wire::audio(Port::new(node, out), Port::new(TWIN, input)))
                .unwrap();
        }
    }
    let v = |id| Input::Value(audio_value(id));
    let sum = |port, output| {
        Operation::SumAudio(Sum {
            port,
            inputs: [audio_value(0), audio_value(1)].into(),
            output: audio_value(output),
        })
    };
    let tasks = layered_task_graph(vec![
        vec![
            Task::new(X, [node_call(X, vec![], vec![0], vec![], vec![])]),
            Task::new(Y, [node_call(Y, vec![], vec![1], vec![], vec![])]),
        ],
        vec![Task::new(
            TWIN,
            [
                sum(Port::new(TWIN, first).to_end(), 2),
                sum(Port::new(TWIN, second).to_end(), 3),
                node_call(TWIN, vec![v(2), v(3)], vec![], vec![], vec![]),
            ],
        )],
    ]);
    let program = Program::new(ValueSizes::new([width; 4]), ValueSizes::new([]), []);
    let storage = Storage::new(audio_arena(4, [0, 1, 2, 3]), ValueLayout::new(0, []));
    (topology, Draft::new(program, tasks, storage))
}

/// `tasks` with the same edges, each task and its priority replaced by what `change` makes of them.
pub(crate) fn rebuild(
    tasks: &TaskGraph,
    mut change: impl FnMut(TaskId, Task, Priority) -> (Task, Priority),
) -> TaskGraph {
    let mut before = vec![Vec::new(); tasks.len()];
    for (id, _) in tasks.tasks() {
        for &next in tasks.successors(id) {
            before[next.index()].push(id.index());
        }
    }
    TaskGraph::build(|builder| {
        let mut placed = Vec::new();
        for (id, task) in tasks.tasks() {
            let (task, priority) = change(id, task.clone(), tasks.priorities()[id.index()]);
            let after: Vec<_> = before[id.index()].iter().map(|&at| placed[at]).collect();
            placed.push(builder.push(task, priority, after));
        }
    })
}

/// Audio value `n`, as an error names it.
pub(crate) fn any_audio(n: u32) -> tutti_graph_spec::AnyValueId {
    tutti_graph_spec::AnyValueId::Audio(ValueId::new(n))
}

/// Event value `n`, as an error names it.
pub(crate) fn any_event(n: u32) -> tutti_graph_spec::AnyValueId {
    tutti_graph_spec::AnyValueId::Event(ValueId::new(n))
}
