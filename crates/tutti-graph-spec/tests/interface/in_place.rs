//! In-place ports: their wires, the rate of an in-place event port, and the verifier's rules for the
//! one buffer an in-place port's input and output share.
//!
//! The fixture `chain` is `S -> N -> Out`: `S` writes stereo audio `a0` and 4 events `e0`, `N`
//! changes both in place (audio `a0 -> a1` at one offset, events `e0 -> e1`, adding 2), and the
//! output reads `a1`.

use crate::fixture::{any_audio, audio_value, event_value, layered};
use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_graph_node::{
    AudioInPlace, AudioOutput, AudioSource, Declaration, EventInPlace, EventOutput, FixedRate,
    PortKind, Rate,
};
use tutti_graph_spec::{
    AnyLineSource, AudioLineSource, AudioSignal, Delay, Draft, EditError, EventSignal, GraphOutput,
    InPlace, Input, NodeCall, NodeKey, Operation, OperationId, Plan, Port, PortValues, Program,
    Reading, Storage, Sum, Task, Topology, ValueCopy, ValueLayout, ValueSizes, VerifyError, Wire,
};
use tutti_units::{Latency, Samples};

const S: NodeKey = NodeKey::new(1);
const N: NodeKey = NodeKey::new(2);
const OUT: NodeKey = NodeKey::new(3);

fn source() -> (Declaration, AudioOutput, EventOutput) {
    let declaration = Declaration::builder()
        .audio_output(ChannelMap::STEREO)
        .event_output(FixedRate::new(4).unwrap())
        .build()
        .unwrap();
    let [audio] = declaration.audio_outputs().indices().unwrap();
    let [events] = declaration.event_outputs().indices().unwrap();
    (declaration, audio, events)
}

/// A node with one in-place stereo port and one in-place event port that adds 2 events.
fn changer() -> (Declaration, AudioInPlace, EventInPlace) {
    let declaration = Declaration::builder()
        .audio_in_place(ChannelMap::STEREO)
        .event_in_place(FixedRate::new(2).unwrap())
        .build()
        .unwrap();
    let [audio] = declaration.audio_in_place().indices().unwrap();
    let [events] = declaration.event_in_place().indices().unwrap();
    (declaration, audio, events)
}

fn chain_graph() -> Topology {
    let (s, s_audio, s_events) = source();
    let (n, n_audio, n_events) = changer();
    let mut topology = Topology::new();
    topology.add_node(S, s).unwrap();
    topology.add_node(N, n).unwrap();
    let out = topology.add_output(OUT, ChannelMap::STEREO).unwrap();
    topology
        .connect(Wire::audio(Port::new(S, s_audio), Port::new(N, n_audio)))
        .unwrap();
    topology
        .connect(Wire::event(Port::new(S, s_events), Port::new(N, n_events)))
        .unwrap();
    topology
        .connect(Wire::audio(Port::new(N, n_audio), out))
        .unwrap();
    topology
}

fn process(
    node: NodeKey,
    audio: PortValues<AudioSignal>,
    events: PortValues<EventSignal>,
) -> Operation {
    Operation::Call(NodeCall::new(node, audio, events))
}

fn in_place<K: tutti_graph_spec::SignalKind>(input: u32, output: u32) -> InPlace<K> {
    InPlace {
        input: tutti_graph_spec::ValueId::new(input),
        output: tutti_graph_spec::ValueId::new(output),
    }
}

/// The draft of `chain`: `S` in the first stage, `N` in the second, each value of `N` at the offset
/// of the value it changes.
fn chain() -> (Topology, Draft) {
    let s = process(
        S,
        PortValues::new([], [audio_value(0)], []),
        PortValues::new([], [event_value(0)], []),
    );
    let n = process(
        N,
        PortValues::new([], [], [in_place(0, 1)]),
        PortValues::new([], [], [in_place(0, 1)]),
    );
    let tasks = layered(vec![vec![Task::new(S, [s])], vec![Task::new(N, [n])]]);
    let program = Program::new(
        ValueSizes::new([ChannelCount::STEREO; 2]),
        ValueSizes::new([Rate::new(4), Rate::new(6)]),
        [GraphOutput {
            node: OUT,
            value: Input::Value(audio_value(1)),
        }],
    );
    let storage = Storage::new(ValueLayout::new(2, [0, 0]), ValueLayout::new(6, [0, 0]));
    (chain_graph(), Draft::new(program, tasks, storage))
}

/// The operation `index` of the task headed by `node`.
fn op(draft: &Draft, node: NodeKey, index: usize) -> OperationId {
    let (task, _) = draft
        .tasks
        .tasks()
        .find(|(_, task)| task.head == node)
        .unwrap();
    draft
        .tasks
        .operations()
        .map(|(id, _)| id)
        .find(|id| id.task == task && id.index() as usize == index)
        .unwrap()
}

/// Edits the operations of the task headed by `node`.
fn edit(draft: &mut Draft, node: NodeKey, change: impl FnOnce(&mut Vec<Operation>)) {
    let mut change = Some(change);
    draft.tasks = crate::fixture::rebuild(&draft.tasks, |_, mut task, priority| {
        if task.head == node {
            let mut list = core::mem::take(&mut task.operations).into_vec();
            (change.take().unwrap())(&mut list);
            task.operations = list.into();
        }
        (task, priority)
    });
}

fn process_of(list: &mut [Operation]) -> &mut NodeCall {
    list.iter_mut()
        .find_map(|operation| match operation {
            Operation::Call(process) => Some(process),
            _ => None,
        })
        .unwrap()
}

#[test]
fn a_wire_runs_into_and_out_of_an_in_place_port() {
    let topology = chain_graph();
    let (_, n_audio, n_events) = changer();
    let sources: Vec<_> = topology.audio_sources(Port::new(N, n_audio)).collect();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].node, S);
    let out_input = topology
        .declaration(OUT)
        .unwrap()
        .audio_inputs()
        .iter()
        .next()
        .unwrap()
        .0;
    let into_out: Vec<_> = topology.audio_sources(Port::new(OUT, out_input)).collect();
    assert_eq!(into_out, [Port::new(N, AudioSource::InPlace(n_audio))]);
    // The in-place event port adds 2 to the 4 events that arrive.
    let rates = topology.event_rates(&tutti_graph_spec::Lifetimes::new());
    assert_eq!(rates.sink(Port::new(N, n_events)), Some(Rate::new(4)));
    assert_eq!(rates.source(Port::new(N, n_events)), Some(Rate::new(6)));
}

#[test]
fn a_wire_from_an_in_place_port_to_itself_is_a_cycle_and_its_map_must_match() {
    let mut topology = chain_graph();
    let (_, n_audio, n_events) = changer();
    let back = Wire::audio(Port::new(N, n_audio), Port::new(N, n_audio));
    assert_eq!(topology.connect(back), Err(EditError::Cycle(back)));
    let events_back = Wire::event(Port::new(N, n_events), Port::new(N, n_events));
    assert_eq!(
        topology.connect(events_back),
        Err(EditError::Cycle(events_back))
    );
    let mono = topology
        .add_output(NodeKey::new(9), ChannelMap::MONO)
        .unwrap();
    assert!(matches!(
        topology.connect(Wire::audio(Port::new(N, n_audio), mono)),
        Err(EditError::ChannelMismatch { .. })
    ));
    // A port the node does not have is named by its kind.
    let (_, s_audio, _) = source();
    let [_, other] = Declaration::builder()
        .audio_in_place(ChannelMap::STEREO)
        .audio_in_place(ChannelMap::STEREO)
        .build()
        .unwrap()
        .audio_in_place()
        .indices()
        .unwrap();
    assert_eq!(
        topology.connect(Wire::audio(Port::new(S, s_audio), Port::new(N, other))),
        Err(EditError::UnknownPort {
            node: N,
            port_kind: PortKind::AudioInPlace,
            position: 1,
            port_count: 1,
        })
    );
}

#[test]
fn a_draft_that_changes_its_wires_values_in_place_is_accepted() {
    let (topology, draft) = chain();
    let plan = Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
    assert_eq!(plan.silence_width(), ChannelCount::STEREO);
}

#[test]
fn the_in_place_event_output_holds_the_added_events_and_its_input() {
    let (topology, mut draft) = chain();
    draft.program.events = ValueSizes::new([Rate::new(4), Rate::new(5)]);
    assert_eq!(
        Plan::verify(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            draft.clone()
        )
        .unwrap_err(),
        VerifyError::ProcessPortSize {
            at: op(&draft, N, 0),
            node: N,
            port_kind: PortKind::EventInPlace,
            position: 0,
            expected: 6,
            found: 5,
        }
    );
}

#[test]
fn an_in_place_input_an_output_reads_after_the_block_is_refused() {
    let (topology, mut draft) = chain();
    draft.program.outputs = [GraphOutput {
        node: OUT,
        value: Input::Value(audio_value(0)),
    }]
    .into();
    assert_eq!(
        Plan::verify(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            draft.clone()
        )
        .unwrap_err(),
        VerifyError::InPlaceOnOutput {
            at: op(&draft, N, 0),
            value: tutti_graph_spec::ValueId::new(0),
        }
    );
}

#[test]
fn an_in_place_input_and_output_at_different_offsets_are_refused() {
    let (topology, mut draft) = chain();
    draft.storage.audio = ValueLayout::new(4, [0, 2]);
    assert_eq!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::InPlaceOffsets {
            input: any_audio(0),
            output: any_audio(1),
        }
    );
}

#[test]
fn a_port_that_reads_the_value_another_port_changes_in_place_must_read_it_first() {
    // T reads S's audio too. With T in a task no edge orders before N, N may change a0 under it.
    let (mut topology, draft) = chain();
    let (t, t_in, _) = crate::fixture::pass(ChannelMap::STEREO);
    let t_key = NodeKey::new(4);
    topology.add_node(t_key, t).unwrap();
    let (_, s_audio, _) = source();
    topology
        .connect(Wire::audio(Port::new(S, s_audio), Port::new(t_key, t_in)))
        .unwrap();
    let with_t = |draft: &Draft, before_n: bool| {
        let mut draft = draft.clone();
        let t_op = process(
            t_key,
            PortValues::new([Input::Value(audio_value(0))], [audio_value(2)], []),
            PortValues::new([], [], []),
        );
        let s = draft.tasks.task_list()[0].clone();
        let n = draft.tasks.task_list()[1].clone();
        let t_task = Task::new(t_key, [t_op]);
        draft.tasks = if before_n {
            layered(vec![vec![s], vec![t_task], vec![n]])
        } else {
            layered(vec![vec![s], vec![n, t_task]])
        };
        draft.program.audio = ValueSizes::new([ChannelCount::STEREO; 3]);
        draft.storage.audio = ValueLayout::new(4, [0, 0, 2]);
        draft
    };
    let unordered = with_t(&draft, false);
    assert_eq!(
        Plan::verify(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            unordered.clone()
        )
        .unwrap_err(),
        VerifyError::InPlaceInputStillRead {
            at: op(&unordered, N, 0),
            value: any_audio(0),
            reader: op(&unordered, t_key, 0),
        }
    );
    Plan::verify(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        with_t(&draft, true),
    )
    .unwrap();
    // Or N changes a copy, and T reads a0 whenever it likes.
    let mut copied = with_t(&draft, false);
    copied.program.audio = ValueSizes::new([ChannelCount::STEREO; 4]);
    copied.storage.audio = ValueLayout::new(6, [0, 4, 2, 4]);
    edit(&mut copied, N, |list| {
        process_of(list).audio.in_place = [in_place(3, 1)].into();
        list.insert(
            0,
            Operation::CopyAudio(ValueCopy {
                input: Input::Value(audio_value(0)),
                output: audio_value(3),
            }),
        );
    });
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), copied).unwrap();
}

#[test]
fn an_in_place_port_with_no_wire_changes_a_copy_of_silence() {
    let (n, _, _) = changer();
    let mut topology = Topology::new();
    topology.add_node(N, n).unwrap();
    let n_op = process(
        N,
        PortValues::new([], [], [in_place(0, 1)]),
        PortValues::new([], [], [in_place(0, 1)]),
    );
    let copies = [
        Operation::CopyAudio(ValueCopy {
            input: Input::Silence(ChannelCount::STEREO),
            output: audio_value(0),
        }),
        Operation::CopyEvents(ValueCopy {
            input: Input::Silence(()),
            output: event_value(0),
        }),
    ];
    let draft = |copies: Vec<Operation>, width: ChannelCount| {
        let mut list = copies;
        list.push(n_op.clone());
        Draft::new(
            Program::new(
                ValueSizes::new([width, ChannelCount::STEREO]),
                ValueSizes::new([Rate::ZERO, Rate::new(2)]),
                [],
            ),
            layered(vec![vec![Task::new(N, list)]]),
            Storage::new(ValueLayout::new(2, [0, 0]), ValueLayout::new(2, [0, 0])),
        )
    };
    Plan::verify(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        draft(copies.to_vec(), ChannelCount::STEREO),
    )
    .unwrap();
    // A copy of silence narrower than the port does not fit the port's buffer.
    let mut narrow = copies.to_vec();
    narrow[0] = Operation::CopyAudio(ValueCopy {
        input: Input::Silence(ChannelCount::MONO),
        output: audio_value(0),
    });
    let narrow = draft(narrow, ChannelCount::MONO);
    assert_eq!(
        Plan::verify(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            narrow.clone()
        )
        .unwrap_err(),
        VerifyError::InPlaceSize {
            at: op(&narrow, N, 2),
            node: N,
            port_kind: PortKind::AudioInPlace,
            position: 0,
            input: 1,
            output: 2,
        }
    );
    // A copy of something else than the silence the port reads is the wrong input.
    let mut wrong = draft(copies.to_vec(), ChannelCount::STEREO);
    wrong.program.audio = ValueSizes::new([ChannelCount::STEREO; 3]);
    wrong.storage.audio = ValueLayout::new(4, [0, 0, 2]);
    edit(&mut wrong, N, |list| {
        list.insert(
            0,
            Operation::CopyAudio(ValueCopy {
                input: Input::Silence(ChannelCount::STEREO),
                output: audio_value(2),
            }),
        );
        list[1] = Operation::CopyAudio(ValueCopy {
            input: Input::Value(audio_value(2)),
            output: audio_value(0),
        });
    });
    assert_eq!(
        Plan::verify(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            wrong.clone()
        )
        .unwrap_err(),
        VerifyError::WrongInput {
            at: op(&wrong, N, 3),
            node: N,
            port_kind: PortKind::AudioInPlace,
            position: 0,
            expected: Reading::Silence(2),
            found: Reading::Value(any_audio(2)),
        }
    );
}

#[test]
fn a_copy_no_in_place_port_reads_is_refused() {
    let (topology, mut draft) = chain();
    draft.program.audio = ValueSizes::new([ChannelCount::STEREO; 3]);
    draft.storage.audio = ValueLayout::new(4, [0, 0, 2]);
    edit(&mut draft, N, |list| {
        list.push(Operation::CopyAudio(ValueCopy {
            input: Input::Value(audio_value(1)),
            output: audio_value(2),
        }));
    });
    assert_eq!(
        Plan::verify(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            draft.clone()
        )
        .unwrap_err(),
        VerifyError::UnclaimedCopy {
            at: op(&draft, N, 1)
        }
    );
}

/// `S` feeds `L` (latency 64), `N` (in place) and `M`; `L` and `N` feed `M` too. `M` arrives at 64,
/// so the wires from `S` and from `N` into `M` wait 64 frames and both sources feed a line.
#[test]
fn an_in_place_input_that_feeds_a_line_is_refused() {
    let (l_key, m_key) = (NodeKey::new(4), NodeKey::new(5));
    let (s, s_audio, _) = source();
    let (n, n_audio, _) = changer();
    let l = Declaration::builder()
        .latency(Latency::new(Samples::new(64)).unwrap())
        .audio_input(ChannelMap::STEREO)
        .audio_output(ChannelMap::STEREO)
        .build()
        .unwrap();
    let [l_in] = l.audio_inputs().indices().unwrap();
    let [l_out] = l.audio_outputs().indices().unwrap();
    let (m, m_in) = {
        let m = Declaration::builder()
            .audio_input(ChannelMap::STEREO)
            .build()
            .unwrap();
        let [m_in] = m.audio_inputs().indices().unwrap();
        (m, m_in)
    };
    let mut topology = Topology::new();
    topology.add_node(S, s).unwrap();
    topology.add_node(N, n).unwrap();
    topology.add_node(l_key, l).unwrap();
    topology.add_node(m_key, m).unwrap();
    let s_port = Port::new(S, s_audio);
    for wire in [
        Wire::audio(s_port, Port::new(l_key, l_in)),
        Wire::audio(s_port, Port::new(N, n_audio)),
        Wire::audio(s_port, Port::new(m_key, m_in)),
        Wire::audio(Port::new(l_key, l_out), Port::new(m_key, m_in)),
        Wire::audio(Port::new(N, n_audio), Port::new(m_key, m_in)),
    ] {
        topology.connect(wire).unwrap();
    }
    let s_line = AudioLineSource::Source(s_port.end());
    let n_line = AudioLineSource::Source(Port::new(N, n_audio).end());
    let none = || PortValues::<EventSignal>::new([], [], []);
    // Values: a0 S, a1 L, a2 N's output, a3 and a4 the delays on the lines of S and N, a5 the sum into
    // M (of S, N and L, in key order), a6 the copy N changes. N's chain a6 -> a2 is at offset 10. N's event port has no wire: it
    // changes e1, a copy of silence, into e2.
    let tasks = layered(vec![
        vec![Task::new(
            S,
            [process(
                S,
                PortValues::new([], [audio_value(0)], []),
                none(),
            )],
        )],
        vec![Task::new(
            l_key,
            [process(
                l_key,
                PortValues::new([Input::Value(audio_value(0))], [audio_value(1)], []),
                none(),
            )],
        )],
        vec![Task::new(
            N,
            [
                Operation::CopyAudio(ValueCopy {
                    input: Input::Value(audio_value(0)),
                    output: audio_value(6),
                }),
                Operation::CopyEvents(ValueCopy {
                    input: Input::Silence(()),
                    output: event_value(1),
                }),
                process(
                    N,
                    PortValues::new([], [], [in_place(6, 2)]),
                    PortValues::new([], [], [in_place(1, 2)]),
                ),
            ],
        )],
        vec![Task::new(
            m_key,
            [
                Operation::DelayAudio(Delay {
                    line: s_line,
                    length: Samples::new(64),
                    generations: (),
                    output: audio_value(3),
                }),
                Operation::DelayAudio(Delay {
                    line: n_line,
                    length: Samples::new(64),
                    generations: (),
                    output: audio_value(4),
                }),
                Operation::SumAudio(Sum {
                    port: Port::new(m_key, m_in).end(),
                    inputs: [audio_value(3), audio_value(4), audio_value(1)].into(),
                    output: audio_value(5),
                }),
                process(
                    m_key,
                    PortValues::new([Input::Value(audio_value(5))], [], []),
                    none(),
                ),
            ],
        )],
    ]);
    let draft = Draft::new(
        Program::new(
            ValueSizes::new([ChannelCount::STEREO; 7]),
            ValueSizes::new([Rate::new(4), Rate::ZERO, Rate::new(2)]),
            [],
        ),
        tasks,
        Storage::new(
            ValueLayout::new(12, [0, 2, 10, 4, 6, 8, 10]),
            ValueLayout::new(6, [0, 4, 4]),
        ),
    );
    // S's events have no wire and no reader; its event output still has a value.
    let mut draft = draft;
    edit(&mut draft, S, |list| {
        process_of(list).events = PortValues::new([], [event_value(0)], [])
    });
    Plan::verify(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        draft.clone(),
    )
    .unwrap();
    // Changing a0 itself in place would change what S's line holds.
    let mut direct = draft.clone();
    edit(&mut direct, N, |list| {
        process_of(list).audio.in_place = [in_place(0, 2)].into()
    });
    assert_eq!(
        Plan::verify(
            &topology,
            &tutti_graph_spec::Lifetimes::new(),
            direct.clone()
        )
        .unwrap_err(),
        VerifyError::InPlaceOnLine {
            at: op(&direct, N, 2),
            value: any_audio(0),
            line: AnyLineSource::Audio(s_line),
        }
    );
}

/// `S` writes 4 events and `Z`, in a task no edge orders with `S`'s, has an unwired in-place event port
/// that adds `added`: it changes a copy of no event. Both values sit at offset 0.
fn beside(added: u32) -> (Topology, Draft) {
    let (s, _, _) = source();
    let z = Declaration::builder()
        .event_in_place(FixedRate::new(added).unwrap())
        .build()
        .unwrap();
    let z_key = NodeKey::new(4);
    let mut topology = Topology::new();
    topology.add_node(S, s).unwrap();
    topology.add_node(z_key, z).unwrap();
    let s_op = process(
        S,
        PortValues::new([], [audio_value(0)], []),
        PortValues::new([], [event_value(0)], []),
    );
    let z_ops = [
        Operation::CopyEvents(ValueCopy {
            input: Input::Silence(()),
            output: event_value(1),
        }),
        process(
            z_key,
            PortValues::new([], [], []),
            PortValues::new([], [], [in_place(1, 2)]),
        ),
    ];
    let draft = Draft::new(
        Program::new(
            ValueSizes::new([ChannelCount::STEREO]),
            ValueSizes::new([Rate::new(4), Rate::ZERO, Rate::new(u64::from(added))]),
            [],
        ),
        layered(vec![vec![Task::new(S, [s_op]), Task::new(z_key, z_ops)]]),
        Storage::new(ValueLayout::new(2, [0]), ValueLayout::new(4, [0, 0, 0])),
    );
    (topology, draft)
}

#[test]
fn a_value_of_no_units_overlaps_nothing() {
    let (topology, draft) = beside(0);
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
    // The same place for a value of one slot is an overlap.
    let (topology, draft) = beside(1);
    assert!(matches!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::UnorderedOverlap { .. }
    ));
}
