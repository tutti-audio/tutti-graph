//! A diamond graph and its plan, built by hand.
//!
//! ```text
//!            +--> a (latency 0)  --+
//!  src (1) --+                     +--> mix (4) --> out (5)
//!            +--> b (latency 64) --+
//! ```
//!
//! `src` also sends events to `a`. Arrivals: `src`, `a` and `b` 0, `mix` 64 (the wire from `a` is
//! delayed by 64 frames), `out` 64, so the alignment is 64. The tasks are the chains: `src`, `a`,
//! `b`, and `mix` alone (the output has no op).

use tutti_buffers::{ChannelCount, ChannelMap, MaxBlock};
use tutti_graph_node::{
    Alignment, Arrival, AudioInput, AudioOutput, Declaration, EventCapacity, RenderConfig,
    RenderMode,
};
use tutti_graph_spec::{
    Align, Arena, Audio, AudioDelayKey, AudioWire, Capacity, Delay, DelayId, Event, EventWire,
    Input, Join, NodeIndex, NodeKey, Op, Plan, Port, Process, Program, RunId, Schedule, Slots,
    Spec, Task, TaskId, ValueId, Values,
};
use tutti_units::{Latency, SampleRate, Samples};

pub(crate) const SRC: NodeKey = NodeKey::new(1);
pub(crate) const A: NodeKey = NodeKey::new(2);
pub(crate) const B: NodeKey = NodeKey::new(3);
pub(crate) const MIX: NodeKey = NodeKey::new(4);
pub(crate) const OUT: NodeKey = NodeKey::new(5);

pub(crate) fn config() -> RenderConfig {
    RenderConfig {
        rate: SampleRate::HZ_48000,
        max_block: MaxBlock::of(Samples::new(64)),
        mode: RenderMode::Offline,
    }
}

/// A node with one stereo input and one stereo output.
pub(crate) fn pass(map: ChannelMap) -> (Declaration, AudioInput, AudioOutput) {
    let declaration = Declaration::new(Latency::ZERO)
        .audio_input(map)
        .audio_output(map)
        .build()
        .unwrap();
    let [input] = declaration.audio_inputs().indices().unwrap();
    let [output] = declaration.audio_outputs().indices().unwrap();
    (declaration, input, output)
}

pub(crate) fn audio_value(id: u32) -> ValueId<Audio> {
    ValueId::new(id)
}

fn run(id: u32) -> RunId<Audio> {
    RunId::new(id)
}

/// The spec of the diamond and the plan that compiles it.
pub(crate) fn diamond() -> (Spec, Plan) {
    let stereo = ChannelMap::STEREO;
    let events = EventCapacity::new(8).unwrap();
    let src = Declaration::new(Latency::ZERO)
        .audio_input(stereo)
        .audio_output(stereo)
        .event_output(events)
        .build()
        .unwrap();
    let with_events = |latency: usize| {
        Declaration::new(Latency::new(Samples::new(latency)))
            .audio_input(stereo)
            .audio_output(stereo)
            .event_input()
            .build()
            .unwrap()
    };
    let [src_out] = src.audio_outputs().indices().unwrap();
    let [src_events] = src.event_outputs().indices().unwrap();
    let a = with_events(0);
    let b = with_events(64);
    let mix = with_events(0);
    let [a_in] = a.audio_inputs().indices().unwrap();
    let [a_out] = a.audio_outputs().indices().unwrap();
    let [a_events] = a.event_inputs().indices().unwrap();
    let [b_in] = b.audio_inputs().indices().unwrap();
    let [b_out] = b.audio_outputs().indices().unwrap();
    let [mix_in] = mix.audio_inputs().indices().unwrap();

    let mut spec = Spec::new(config());
    spec.add(SRC, src).unwrap();
    spec.add(A, a).unwrap();
    spec.add(B, b).unwrap();
    spec.add(MIX, mix).unwrap();
    let out_in = spec.add_output(OUT, stereo).unwrap();
    let a_to_mix = AudioWire::new(Port::new(A, a_out), Port::new(MIX, mix_in));
    let mix_out = {
        let d = spec.declaration(MIX).unwrap();
        d.audio_outputs().indices::<1>().unwrap()[0]
    };
    spec.connect(AudioWire::new(Port::new(SRC, src_out), Port::new(A, a_in)))
        .unwrap();
    spec.connect(AudioWire::new(Port::new(SRC, src_out), Port::new(B, b_in)))
        .unwrap();
    spec.connect(a_to_mix).unwrap();
    spec.connect(AudioWire::new(Port::new(B, b_out), Port::new(MIX, mix_in)))
        .unwrap();
    spec.connect(AudioWire::new(Port::new(MIX, mix_out), out_in))
        .unwrap();
    spec.connect(EventWire::new(
        Port::new(SRC, src_events),
        Port::new(A, a_events),
    ))
    .unwrap();

    // Values: v0 src.out, v1 a.out, v2 b.out, v3 the aligned v1, v4 the join of v3 and v2, v5
    // mix.out. Event value e0 is src's event output.
    let v = audio_value;
    let process = |node,
                   arrival,
                   audio_inputs: Vec<Input<Audio>>,
                   audio_outputs: Vec<u32>,
                   event_inputs: Vec<Input<Event>>,
                   event_outputs: Vec<u32>| {
        Op::Process(Process {
            node: NodeIndex::new(node),
            arrival: Arrival::new(Samples::new(arrival)),
            audio_inputs: audio_inputs.into(),
            audio_outputs: audio_outputs.into_iter().map(v).collect(),
            event_inputs: event_inputs.into(),
            event_outputs: event_outputs.into_iter().map(ValueId::new).collect(),
        })
    };
    let tasks: Vec<Task> = vec![
        Task {
            ops: [process(0, 0, vec![Input::Idle], vec![0], vec![], vec![0])].into(),
        },
        Task {
            ops: [process(
                1,
                0,
                vec![Input::Value(v(0))],
                vec![1],
                vec![Input::Value(ValueId::new(0))],
                vec![],
            )]
            .into(),
        },
        Task {
            ops: [process(
                2,
                0,
                vec![Input::Value(v(0))],
                vec![2],
                vec![Input::Idle],
                vec![],
            )]
            .into(),
        },
        Task {
            ops: [
                Op::AlignAudio(Align {
                    source: v(1),
                    out: v(3),
                    delay: DelayId::new(0),
                }),
                Op::JoinAudio(Join {
                    sources: [v(3), v(2)].into(),
                    out: v(4),
                }),
                process(
                    3,
                    64,
                    vec![Input::Value(v(4))],
                    vec![5],
                    vec![Input::Idle],
                    vec![],
                ),
            ]
            .into(),
        },
    ];
    let program = Program {
        nodes: [SRC, A, B, MIX].into(),
        tasks: tasks.into(),
        audio: Values::<Audio>::new([ChannelCount::STEREO; 6]),
        events: Values::<Event>::new([Capacity::new(8).unwrap()]),
        audio_delays: [Delay {
            key: AudioDelayKey::Wire(a_to_mix),
            len: Samples::new(64),
        }]
        .into(),
        event_delays: [].into(),
        outputs: [(OUT, Input::Value(v(5)))].into(),
    };
    let slots = Slots {
        audio: Arena::<Audio> {
            of_value: [1, 2, 3, 1, 4, 5].map(run).into(),
            sizes: [ChannelCount::STEREO; 6].into(),
        },
        events: Arena::<Event> {
            of_value: [RunId::new(1)].into(),
            sizes: [Capacity::new(0).unwrap(), Capacity::new(8).unwrap()].into(),
        },
    };
    let schedule = Schedule::new([
        vec![TaskId::new(0)],
        vec![TaskId::new(1), TaskId::new(2)],
        vec![TaskId::new(3)],
    ])
    .unwrap();
    let plan = Plan {
        program,
        slots,
        schedule,
        alignment: Alignment::new(Samples::new(64)),
    };
    (spec, plan)
}
