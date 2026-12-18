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
    AudioSignal, BufferId, Buffers, Delay, DelaySite, Draft, EventSignal, Graph, NodeKey,
    Operation, Port, PortValues, Process, Program, Stages, Sum, Task, ValueId, Wire,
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

pub(crate) fn audio_value(id: u32) -> ValueId<AudioSignal> {
    ValueId::new(id)
}

fn buffer(id: u32) -> BufferId<AudioSignal> {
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
    graph.add_node(SRC, src).unwrap();
    graph.add_node(A, a).unwrap();
    graph.add_node(B, b).unwrap();
    graph.add_node(MIX, mix).unwrap();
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

    // Values: v0 src.out, v1 a.out, v2 b.out, v3 the delayed v1, v4 the sum of v3 and v2, v5
    // mix.out. EventSignal value e0 is src's event output.
    let v = audio_value;
    let process = |node,
                   arrival,
                   audio_inputs: Vec<Option<ValueId<AudioSignal>>>,
                   audio_outputs: Vec<u32>,
                   event_inputs: Vec<Option<ValueId<EventSignal>>>,
                   event_outputs: Vec<u32>| {
        Operation::Process(Process::new(
            node,
            Arrival::new(Samples::new(arrival)),
            PortValues::new(audio_inputs, audio_outputs.into_iter().map(v)),
            PortValues::new(event_inputs, event_outputs.into_iter().map(ValueId::new)),
        ))
    };
    let tasks: Vec<Task> = vec![
        Task::new([process(SRC, 0, vec![None], vec![0], vec![], vec![0])]),
        Task::new([process(
            A,
            0,
            vec![Some(v(0))],
            vec![1],
            vec![Some(ValueId::new(0))],
            vec![],
        )]),
        Task::new([process(B, 0, vec![Some(v(0))], vec![2], vec![None], vec![])]),
        Task::new([
            Operation::DelayAudio(Delay {
                input: v(1),
                output: v(3),
                site: DelaySite::Wire(a_to_mix),
                length: Samples::new(64),
            }),
            Operation::SumAudio(Sum {
                inputs: [v(3), v(2)].into(),
                output: v(4),
            }),
            process(MIX, 64, vec![Some(v(4))], vec![5], vec![None], vec![]),
        ]),
    ];
    let program = Program::new(
        tasks,
        [ChannelCount::STEREO; 6],
        [EventCapacity::new(8).unwrap()],
        [(OUT, Some(v(5)))],
    );
    let audio =
        Buffers::<AudioSignal>::new([0, 1, 2, 0, 3, 4].map(buffer), [ChannelCount::STEREO; 5]);
    let events = Buffers::<EventSignal>::new([BufferId::new(0)], [EventCapacity::new(8).unwrap()]);
    let stages = Stages::new([1, 2, 1]).unwrap();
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
