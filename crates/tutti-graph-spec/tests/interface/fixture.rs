//! A diamond graph and its draft, built by hand.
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

use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_graph_node::{Alignment, Arrival, AudioInput, AudioOutput, Declaration, EventCapacity};
use tutti_graph_spec::{
    Align, Audio, AudioDelayKey, Bindings, BufferId, Buffers, Delay, DelayId, Draft, Event, Graph,
    Input, Join, NodeIndex, NodeKey, Op, Port, Process, Program, Schedule, Tables, Task, ValueId,
    Values, Wire,
};
use tutti_units::{Latency, Samples};

pub(crate) const SRC: NodeKey = NodeKey::new(1);
pub(crate) const A: NodeKey = NodeKey::new(2);
pub(crate) const B: NodeKey = NodeKey::new(3);
pub(crate) const MIX: NodeKey = NodeKey::new(4);
pub(crate) const OUT: NodeKey = NodeKey::new(5);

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

fn buffer(id: u32) -> BufferId<Audio> {
    BufferId::new(id)
}

/// The graph of the diamond and the draft that compiles it.
pub(crate) fn diamond() -> (Graph, Draft) {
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

    let mut graph = Graph::new();
    graph.add(SRC, src).unwrap();
    graph.add(A, a).unwrap();
    graph.add(B, b).unwrap();
    graph.add(MIX, mix).unwrap();
    let out_in = graph.add_output(OUT, stereo).unwrap();
    let a_to_mix = Wire::Audio {
        from: Port::new(A, a_out),
        to: Port::new(MIX, mix_in),
    };
    let mix_out = {
        let d = graph.declaration(MIX).unwrap();
        d.audio_outputs().indices::<1>().unwrap()[0]
    };
    graph
        .connect(Wire::Audio {
            from: Port::new(SRC, src_out),
            to: Port::new(A, a_in),
        })
        .unwrap();
    graph
        .connect(Wire::Audio {
            from: Port::new(SRC, src_out),
            to: Port::new(B, b_in),
        })
        .unwrap();
    graph.connect(a_to_mix).unwrap();
    graph
        .connect(Wire::Audio {
            from: Port::new(B, b_out),
            to: Port::new(MIX, mix_in),
        })
        .unwrap();
    graph
        .connect(Wire::Audio {
            from: Port::new(MIX, mix_out),
            to: out_in,
        })
        .unwrap();
    graph
        .connect(Wire::Event {
            from: Port::new(SRC, src_events),
            to: Port::new(A, a_events),
        })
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
        Op::Process(Process::new(
            NodeIndex::new(node),
            Arrival::new(Samples::new(arrival)),
            Bindings::new(audio_inputs, audio_outputs.into_iter().map(v)),
            Bindings::new(event_inputs, event_outputs.into_iter().map(ValueId::new)),
        ))
    };
    let tasks: Vec<Task> = vec![
        Task::new([process(0, 0, vec![Input::Idle], vec![0], vec![], vec![0])]),
        Task::new([process(
            1,
            0,
            vec![Input::Value(v(0))],
            vec![1],
            vec![Input::Value(ValueId::new(0))],
            vec![],
        )]),
        Task::new([process(
            2,
            0,
            vec![Input::Value(v(0))],
            vec![2],
            vec![Input::Idle],
            vec![],
        )]),
        Task::new([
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
        ]),
    ];
    let program = Program::new(
        [SRC, A, B, MIX],
        tasks,
        Tables::new(
            Values::<Audio>::new([ChannelCount::STEREO; 6]),
            [Delay {
                key: AudioDelayKey::Wire(a_to_mix),
                len: Samples::new(64),
            }],
        ),
        Tables::new(Values::<Event>::new([EventCapacity::new(8).unwrap()]), []),
        [(OUT, Input::Value(v(5)))],
    );
    let audio = Buffers::<Audio>::new([0, 1, 2, 0, 3, 4].map(buffer), [ChannelCount::STEREO; 5]);
    let events = Buffers::<Event>::new([BufferId::new(0)], [EventCapacity::new(8).unwrap()]);
    let stages = Schedule::new([1, 2, 1]).unwrap();
    let draft = Draft::new(
        program,
        stages,
        audio,
        events,
        ChannelCount::STEREO,
        Alignment::new(Samples::new(64)),
    );
    (graph, draft)
}
