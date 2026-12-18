//! The verifier over plans built by hand: one accepted draft and one seeded break for each check.

use crate::fixture::{MIX, OUT, audio_value, diamond};
use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_graph_node::{Alignment, Arrival, EventCapacity};
use tutti_graph_spec::{
    Audio, BufferId, Delay, DelaySite, Draft, Event, MAX_LATENCY, NodeKey, Op, OpId, Plan,
    Schedule, Sum, TaskId, ValueKind, VerifyError, Wire,
};
use tutti_units::Samples;

fn at(task: u32, index: usize) -> OpId {
    OpId {
        task: TaskId::new(task),
        index,
    }
}

/// The error `verify` gives for the diamond's draft after `mutate`.
fn refuse(mutate: impl FnOnce(&mut Draft)) -> VerifyError {
    let (graph, mut draft) = diamond();
    mutate(&mut draft);
    Plan::verify(&graph, draft).unwrap_err()
}

/// Stores the tasks of `draft` in the order `order` lists (by their place in the diamond) and cuts
/// them into stages of the lengths `lens`.
fn arrange(draft: &mut Draft, order: &[usize], lens: &[usize]) {
    let tasks: Vec<_> = order
        .iter()
        .map(|&t| draft.program.tasks[t].clone())
        .collect();
    draft.program.tasks = tasks.into();
    draft.stages = Schedule::new(lens.iter().copied()).unwrap();
}

fn ops_of(draft: &mut Draft, task: usize) -> Vec<Op> {
    draft.program.tasks[task].ops.to_vec()
}

#[test]
fn a_correct_plan_is_accepted() {
    let (graph, draft) = diamond();
    let verified = Plan::verify(&graph, draft.clone()).unwrap();
    assert_eq!(verified.draft(), &draft);
}

#[test]
fn a_correct_plan_in_another_order_within_a_stage_is_accepted() {
    let (graph, mut draft) = diamond();
    arrange(&mut draft, &[0, 2, 1, 3], &[1, 2, 1]);
    Plan::verify(&graph, draft).unwrap();
}

// Order: a read after its write.

#[test]
fn a_read_in_an_earlier_stage_than_its_write_is_refused() {
    // The tasks run as the diamond's 0, 3, 1, 2: the writer of v1 is now at position 2 and its
    // reader, the mix, at position 1.
    let error = refuse(|draft| arrange(draft, &[0, 3, 1, 2], &[1, 1, 2]));
    assert!(matches!(
        error,
        VerifyError::ReadOrder { kind: ValueKind::Audio, value: 1, writer, reader }
            if writer == at(2, 0) && reader == at(1, 0)
    ));
}

#[test]
fn a_read_in_the_same_stage_as_its_write_is_refused() {
    let error = refuse(|draft| arrange(draft, &[0, 1, 2, 3], &[1, 3]));
    assert!(matches!(error, VerifyError::ReadOrder { .. }), "{error}");
}

#[test]
fn a_read_before_its_write_in_one_task_is_refused() {
    let error = refuse(|draft| {
        let mut ops = ops_of(draft, 3);
        ops.swap(0, 1);
        draft.program.tasks[3].ops = ops.into();
    });
    // The sum (now first) reads v3, which the delay (now second) writes.
    assert!(matches!(
        error,
        VerifyError::ReadOrder { kind: ValueKind::Audio, value: 3, writer, reader }
            if writer == at(3, 1) && reader == at(3, 0)
    ));
}

#[test]
fn an_op_that_reads_its_own_output_is_refused() {
    let error = refuse(|draft| {
        let mut ops = ops_of(draft, 3);
        ops[1] = Op::SumAudio(Sum {
            inputs: [audio_value(4), audio_value(2)].into(),
            output: audio_value(4),
        });
        draft.program.tasks[3].ops = ops.into();
    });
    assert!(matches!(error, VerifyError::ReadOrder { .. }), "{error}");
}

// Storage: values that share a buffer have disjoint stage intervals.

#[test]
fn two_values_live_in_one_stage_in_one_buffer_are_refused() {
    // v3 and v4 are both written in stage 2.
    let error = refuse(|draft| draft.audio.of_value[4] = BufferId::new(0));
    assert_eq!(
        error,
        VerifyError::Overlap {
            kind: ValueKind::Audio,
            buffer: 0,
            first: 3,
            second: 4
        }
    );
}

#[test]
fn a_value_is_live_until_its_last_read() {
    // v1 is written in stage 1 and read in stage 2, so v3 (written in stage 2) cannot take its buffer.
    let error = refuse(|draft| draft.audio.of_value[3] = BufferId::new(1));
    assert!(matches!(
        error,
        VerifyError::Overlap {
            first: 1,
            second: 3,
            ..
        }
    ));
}

#[test]
fn an_output_value_is_live_to_the_end() {
    // v5 is the output's value, so it is live past stage 2 and overlaps v3 in stage 2.
    let error = refuse(|draft| draft.audio.of_value[5] = BufferId::new(0));
    assert!(matches!(error, VerifyError::Overlap { .. }), "{error}");
}

#[test]
fn an_output_value_stays_live_after_the_last_stage() {
    // The output reads v0, which is read last in stage 1; v3 is written in stage 2 into its buffer.
    // The app reads an output after the render, so v0 is live to the end and the share is refused.
    let error = refuse(|draft| draft.program.outputs = [(OUT, Some(audio_value(0)))].into());
    assert!(matches!(
        error,
        VerifyError::Overlap {
            first: 0,
            second: 3,
            ..
        }
    ));
}

#[test]
fn the_slot_of_a_port_is_zero_for_idle_and_the_buffer_plus_one_for_a_value() {
    // The diamond's v3 is in buffer 0 and v4 in buffer 3; its one event value is in buffer 0.
    let (_, draft) = diamond();
    assert_eq!(draft.audio.slot(None), Some(0));
    assert_eq!(draft.audio.slot(Some(audio_value(3))), Some(1));
    assert_eq!(draft.audio.slot(Some(audio_value(4))), Some(4));
    assert_eq!(draft.audio.slot(Some(audio_value(6))), None);
    let event = tutti_graph_spec::ValueId::<Event>::new;
    assert_eq!(draft.events.slot(None), Some(0));
    assert_eq!(draft.events.slot(Some(event(0))), Some(1));
    assert_eq!(draft.events.slot(Some(event(1))), None);
}

/// The stage interval of each audio value of the diamond, by hand: written in the stage of its
/// task, last read in the stage of its last reader, the output's value to one past the last stage.
const INTERVALS: [(usize, usize); 6] = [(0, 1), (1, 2), (1, 2), (2, 2), (2, 2), (2, 3)];

#[test]
fn every_single_reassignment_is_accepted_exactly_when_the_intervals_are_disjoint() {
    let (graph, draft) = diamond();
    let buffers = draft.audio.sizes.len() as u32;
    let overlap =
        |a: usize, b: usize| INTERVALS[a].0 <= INTERVALS[b].1 && INTERVALS[b].0 <= INTERVALS[a].1;
    let mut accepted = 0;
    for value in 0..6 {
        for buffer in 0..buffers {
            let mut draft = draft.clone();
            draft.audio.of_value[value] = BufferId::new(buffer);
            let others = draft.audio.of_value.clone();
            let safe = (0..6).all(|other| {
                other == value || others[other] != BufferId::new(buffer) || !overlap(value, other)
            });
            let verdict = Plan::verify(&graph, draft);
            assert_eq!(verdict.is_ok(), safe, "value {value} into buffer {buffer}");
            accepted += usize::from(safe);
        }
    }
    // Each value keeps its own buffer, and some move to a free or compatible buffer.
    assert!(accepted >= 6);
}

// Well-formed: a missing op, a value with no writer.

#[test]
fn a_node_with_no_process_op_is_refused() {
    let error = refuse(|draft| {
        let mut ops = ops_of(draft, 3);
        ops.pop();
        draft.program.tasks[3].ops = ops.into();
    });
    assert_eq!(error, VerifyError::MissingProcess { node: MIX });
}

#[test]
fn a_second_process_of_a_node_rewrites_its_values_and_is_refused() {
    let error = refuse(|draft| {
        let mut ops = ops_of(draft, 2);
        ops.extend(ops_of(draft, 2));
        draft.program.tasks[2].ops = ops.into();
    });
    assert!(
        matches!(error, VerifyError::DuplicateWriter { kind: ValueKind::Audio, value: 2, first, second }
        if first == at(2, 0) && second == at(2, 1))
    );
}

/// A node with one input and no output runs, and runs once: a draft with two ops for it is refused.
#[test]
fn a_node_with_no_outputs_has_exactly_one_process() {
    use tutti_graph_node::Declaration;
    use tutti_graph_spec::{Bindings, Buffers, Graph, Process, Program};
    use tutti_units::Latency;
    let sink = Declaration::new(Latency::ZERO)
        .audio_input(ChannelMap::MONO)
        .build()
        .unwrap();
    let mut graph = Graph::new();
    graph.add(NodeKey::new(1), sink).unwrap();
    let process = || {
        Op::Process(Process::new(
            NodeKey::new(1),
            Arrival::ZERO,
            Bindings::new([None], []),
            Bindings::new([], []),
        ))
    };
    let draft = |ops: Vec<Op>| {
        Draft::new(
            Program::new([tutti_graph_spec::Task::new(ops)], [], [], []),
            Schedule::new([1]).unwrap(),
            Buffers::new([], []),
            Buffers::new([], []),
            ChannelCount::MONO,
            Alignment::ZERO,
        )
    };
    Plan::verify(&graph, draft(vec![process()])).unwrap();
    let error = Plan::verify(&graph, draft(vec![process(), process()])).unwrap_err();
    assert!(
        matches!(error, VerifyError::DuplicateProcess { first, second, .. }
        if first == at(0, 0) && second == at(0, 1))
    );
    let error = Plan::verify(&graph, draft(vec![])).unwrap_err();
    assert_eq!(
        error,
        VerifyError::MissingProcess {
            node: NodeKey::new(1)
        }
    );
}

#[test]
fn a_missing_delay_leaves_its_value_without_a_writer() {
    let error = refuse(|draft| {
        let mut ops = ops_of(draft, 3);
        ops.remove(0);
        draft.program.tasks[3].ops = ops.into();
    });
    assert_eq!(
        error,
        VerifyError::MissingWriter {
            kind: ValueKind::Audio,
            value: 3
        }
    );
}

#[test]
fn a_missing_sum_leaves_its_value_without_a_writer() {
    let error = refuse(|draft| {
        let mut ops = ops_of(draft, 3);
        ops.remove(1);
        draft.program.tasks[3].ops = ops.into();
    });
    assert_eq!(
        error,
        VerifyError::MissingWriter {
            kind: ValueKind::Audio,
            value: 4
        }
    );
}

#[test]
fn a_value_nobody_writes_is_refused() {
    let error = refuse(|draft| {
        draft.program.audio = [draft.program.audio.to_vec(), vec![ChannelCount::STEREO]]
            .concat()
            .into();
        draft.audio.of_value = [draft.audio.of_value.to_vec(), vec![BufferId::new(0)]]
            .concat()
            .into();
    });
    assert_eq!(
        error,
        VerifyError::MissingWriter {
            kind: ValueKind::Audio,
            value: 6
        }
    );
}

#[test]
fn a_value_with_two_writers_is_refused() {
    let error = refuse(|draft| {
        let mut ops = ops_of(draft, 3);
        ops.insert(
            1,
            Op::SumAudio(Sum {
                inputs: [audio_value(1)].into(),
                output: audio_value(3),
            }),
        );
        draft.program.tasks[3].ops = ops.into();
    });
    assert!(matches!(
        error,
        VerifyError::DuplicateWriter { kind: ValueKind::Audio, value: 3, first, second }
            if first == at(3, 0) && second == at(3, 1)
    ));
}

#[test]
fn an_id_out_of_range_is_refused() {
    let error = refuse(|draft| {
        let mut ops = ops_of(draft, 3);
        ops[1] = Op::SumAudio(Sum {
            inputs: [audio_value(3), audio_value(99)].into(),
            output: audio_value(4),
        });
        draft.program.tasks[3].ops = ops.into();
    });
    assert_eq!(
        error,
        VerifyError::UnknownValue {
            at: at(3, 1),
            kind: ValueKind::Audio,
            value: 99
        }
    );
}

#[test]
fn a_buffer_of_the_wrong_size_is_refused() {
    let error = refuse(|draft| draft.audio.sizes[0] = ChannelCount::MONO);
    assert!(matches!(
        error,
        VerifyError::BufferSize {
            kind: ValueKind::Audio,
            value: 0,
            buffer: 0,
            expected: 2,
            found: 1
        }
    ));
}

#[test]
fn a_buffer_that_does_not_exist_is_refused() {
    let error = refuse(|draft| draft.audio.of_value[2] = BufferId::new(40));
    assert_eq!(
        error,
        VerifyError::UnknownBuffer {
            kind: ValueKind::Audio,
            value: 2,
            buffer: 40
        }
    );
}

#[test]
fn a_port_whose_value_is_not_of_the_declared_width_is_refused() {
    // a's output port is stereo; make its value and the value's buffer mono.
    let error = refuse(|draft| {
        draft.program.audio[1] = ChannelCount::MONO;
        draft.audio.sizes[1] = ChannelCount::MONO;
    });
    assert!(matches!(
        error,
        VerifyError::PortSize {
            expected: 2,
            found: 1,
            ..
        }
    ));
}

#[test]
fn an_event_output_of_the_wrong_capacity_is_refused() {
    let error = refuse(|draft| {
        draft.program.events[0] = EventCapacity::new(4).unwrap();
        draft.events.sizes[0] = EventCapacity::new(4).unwrap();
    });
    assert!(matches!(
        error,
        VerifyError::PortSize {
            expected: 8,
            found: 4,
            ..
        }
    ));
}

#[test]
fn an_idle_buffer_narrower_than_its_port_is_refused() {
    // src's audio input is unwired, so it reads the idle buffer.
    let error = refuse(|draft| draft.idle = ChannelCount::MONO);
    assert!(matches!(
        error,
        VerifyError::IdleWidth {
            expected: 2,
            idle: 1,
            ..
        }
    ));
}

#[test]
fn a_process_with_the_wrong_number_of_ports_is_refused() {
    let error = refuse(|draft| {
        let mut ops = ops_of(draft, 1);
        let Op::Process(process) = &mut ops[0] else {
            unreachable!()
        };
        process.audio.inputs = [].into();
        draft.program.tasks[1].ops = ops.into();
    });
    assert!(matches!(
        error,
        VerifyError::PortCount {
            expected: 1,
            found: 0,
            ..
        }
    ));
}

#[test]
fn a_process_for_an_output_or_an_absent_key_is_refused() {
    // OUT is an output of the graph and 9 is no key: neither is a node, so neither can be processed.
    for key in [OUT, NodeKey::new(9)] {
        let error = refuse(|draft| {
            let mut ops = ops_of(draft, 1);
            let Op::Process(process) = &mut ops[0] else {
                unreachable!()
            };
            process.node = key;
            draft.program.tasks[1].ops = ops.into();
        });
        assert_eq!(
            error,
            VerifyError::UnknownNode {
                at: at(1, 0),
                node: key
            }
        );
    }
}

#[test]
fn the_outputs_must_be_the_specs_outputs() {
    let error = refuse(|draft| draft.program.outputs = [(NodeKey::new(6), None)].into());
    assert_eq!(error, VerifyError::OutputKeys);
    let error = refuse(|draft| draft.program.outputs = [].into());
    assert_eq!(error, VerifyError::OutputKeys);
}

#[test]
fn an_output_of_the_wrong_width_is_refused() {
    let (mut graph, draft) = diamond();
    graph.remove(OUT).unwrap();
    graph.add_output(OUT, ChannelMap::MONO).unwrap();
    let error = Plan::verify(&graph, draft).unwrap_err();
    assert_eq!(
        error,
        VerifyError::OutputSize {
            output: OUT,
            expected: 1,
            found: 2
        }
    );
}

#[test]
fn an_output_that_reads_a_missing_value_is_refused() {
    let error = refuse(|draft| draft.program.outputs = [(OUT, Some(audio_value(77)))].into());
    assert!(matches!(error, VerifyError::OutputValue { output, .. } if output == OUT));
}

/// The diamond with an event sum of `e0` twice, writing a value of capacity `out`.
fn with_event_sum(out: usize) -> (tutti_graph_spec::Graph, Draft) {
    let (graph, mut draft) = diamond();
    let e = tutti_graph_spec::ValueId::<Event>::new;
    let capacity = |events| EventCapacity::new(events).unwrap();
    draft.program.events = [capacity(8), capacity(out)].into();
    draft.events.sizes = [capacity(8), capacity(out)].into();
    draft.events.of_value = [BufferId::new(0), BufferId::new(1)].into();
    let mut ops = ops_of(&mut draft, 3);
    ops.insert(
        0,
        Op::SumEvents(Sum {
            inputs: [e(0), e(0)].into(),
            output: e(1),
        }),
    );
    draft.program.tasks[3].ops = ops.into();
    (graph, draft)
}

#[test]
fn a_sum_of_events_holds_the_sum_of_its_inputs() {
    let (graph, draft) = with_event_sum(16);
    Plan::verify(&graph, draft).unwrap();
    let (graph, draft) = with_event_sum(8);
    let error = Plan::verify(&graph, draft).unwrap_err();
    assert!(matches!(
        error,
        VerifyError::OpSize {
            kind: ValueKind::Event,
            expected: 16,
            found: 8,
            ..
        }
    ));
}

#[test]
fn the_schedule_must_count_the_tasks_of_the_program() {
    let error = refuse(|draft| arrange(draft, &[0, 1, 2, 3], &[1, 2]));
    assert_eq!(
        error,
        VerifyError::TaskCount {
            tasks: 4,
            stages: 3
        }
    );
    let error = refuse(|draft| arrange(draft, &[0, 1, 2, 3], &[1, 2, 1, 1]));
    assert_eq!(
        error,
        VerifyError::TaskCount {
            tasks: 4,
            stages: 5
        }
    );
}

#[test]
fn the_first_failing_check_is_the_error() {
    // A draft that breaks all three: the well-formed check names it.
    let error = refuse(|draft| {
        arrange(draft, &[0, 3, 1, 2], &[1, 1, 2]);
        draft.audio.of_value[4] = BufferId::new(0);
        draft.program.outputs = [].into();
    });
    assert_eq!(error, VerifyError::OutputKeys);
    let error = refuse(|draft| {
        arrange(draft, &[0, 3, 1, 2], &[1, 1, 2]);
        draft.audio.of_value[4] = BufferId::new(0);
    });
    assert!(matches!(error, VerifyError::ReadOrder { .. }), "{error}");
}

// Delays: one op for each site, at a site of the graph, of one size and a bounded length.

/// The delay op of the diamond: the first op of the mix's task, the delay of the wire from `a`.
fn mix_delay(draft: &mut Draft) -> &mut Delay<Audio> {
    let Op::DelayAudio(delay) = &mut draft.program.tasks[3].ops[0] else {
        unreachable!()
    };
    delay
}

/// The diamond with a seventh audio value, `v6`, of the width `size` in a buffer of its own.
fn with_extra_value(size: ChannelCount) -> (tutti_graph_spec::Graph, Draft) {
    let (graph, mut draft) = diamond();
    draft.program.audio = [draft.program.audio.to_vec(), vec![size]].concat().into();
    draft.audio.sizes = [draft.audio.sizes.to_vec(), vec![size]].concat().into();
    draft.audio.of_value = [draft.audio.of_value.to_vec(), vec![BufferId::new(5)]]
        .concat()
        .into();
    (graph, draft)
}

#[test]
fn a_delay_moves_a_value_into_one_of_its_own_size() {
    // The delay writes a mono v6 from the stereo v1.
    let (graph, mut draft) = with_extra_value(ChannelCount::MONO);
    mix_delay(&mut draft).output = audio_value(6);
    assert_eq!(
        Plan::verify(&graph, draft).unwrap_err(),
        VerifyError::OpSize {
            at: at(3, 0),
            kind: ValueKind::Audio,
            expected: 2,
            found: 1
        }
    );
}

#[test]
fn two_delay_ops_at_one_site_are_refused() {
    // A second delay of `mix.out` into v6, at the site of the first.
    let (graph, mut draft) = with_extra_value(ChannelCount::STEREO);
    let site = mix_delay(&mut draft).site;
    let mut ops = ops_of(&mut draft, 3);
    ops.push(Op::DelayAudio(Delay {
        input: audio_value(5),
        output: audio_value(6),
        site,
        length: Samples::new(1),
    }));
    draft.program.tasks[3].ops = ops.into();
    assert_eq!(
        Plan::verify(&graph, draft).unwrap_err(),
        VerifyError::DuplicateDelaySite {
            site,
            first: at(3, 0),
            second: at(3, 3),
        }
    );
}

#[test]
fn a_delay_at_a_wire_the_graph_lacks_is_refused() {
    let error = refuse(|draft| {
        let DelaySite::Wire(Wire::Audio { from, mut to }) = mix_delay(draft).site else {
            unreachable!()
        };
        to.key = NodeKey::new(99);
        mix_delay(draft).site = DelaySite::Wire(Wire::Audio { from, to });
    });
    assert_eq!(error, VerifyError::UnknownDelaySite { at: at(3, 0) });
}

#[test]
fn an_audio_delay_at_an_event_wire_is_refused() {
    let (graph, mut draft) = diamond();
    let wire = graph
        .wires()
        .find(|w| matches!(w, Wire::Event { .. }))
        .unwrap();
    mix_delay(&mut draft).site = DelaySite::Wire(wire);
    assert_eq!(
        Plan::verify(&graph, draft).unwrap_err(),
        VerifyError::UnknownDelaySite { at: at(3, 0) }
    );
}

#[test]
fn an_audio_delay_at_an_input_port_that_is_not_an_outputs_is_refused() {
    // The mix is a node, so its input port is no site of an output.
    let (graph, mut draft) = diamond();
    let wire = graph
        .wires()
        .find_map(|w| match w {
            Wire::Audio { to, .. } if to.key == MIX => Some(to),
            _ => None,
        })
        .unwrap();
    mix_delay(&mut draft).site = DelaySite::Output(wire);
    assert_eq!(
        Plan::verify(&graph, draft).unwrap_err(),
        VerifyError::UnknownDelaySite { at: at(3, 0) }
    );
}

/// The diamond with a delay of `e0` into a second event value, at `site`.
fn with_event_delay(site: DelaySite) -> (tutti_graph_spec::Graph, Draft) {
    let (graph, mut draft) = diamond();
    let e = tutti_graph_spec::ValueId::<Event>::new;
    let capacity = EventCapacity::new(8).unwrap();
    draft.program.events = [capacity, capacity].into();
    draft.events.sizes = [capacity, capacity].into();
    draft.events.of_value = [BufferId::new(0), BufferId::new(1)].into();
    let mut ops = ops_of(&mut draft, 3);
    ops.insert(
        0,
        Op::DelayEvents(Delay {
            input: e(0),
            output: e(1),
            site,
            length: Samples::new(1),
        }),
    );
    draft.program.tasks[3].ops = ops.into();
    (graph, draft)
}

#[test]
fn an_event_delay_at_an_audio_wire_is_refused() {
    let (graph, _) = diamond();
    let wire = graph
        .wires()
        .find(|w| matches!(w, Wire::Audio { .. }))
        .unwrap();
    let (graph, draft) = with_event_delay(DelaySite::Wire(wire));
    assert_eq!(
        Plan::verify(&graph, draft).unwrap_err(),
        VerifyError::UnknownDelaySite { at: at(3, 0) }
    );
}

#[test]
fn an_event_delay_at_an_event_wire_is_accepted_and_at_an_output_port_is_refused() {
    let (graph, _) = diamond();
    let event = graph
        .wires()
        .find(|w| matches!(w, Wire::Event { .. }))
        .unwrap();
    let (graph, draft) = with_event_delay(DelaySite::Wire(event));
    Plan::verify(&graph, draft).unwrap();
    // An output has no event port: its audio port is no site of an event delay.
    let port = graph.outputs().next().map(|(key, declaration)| {
        let [index] = declaration.audio_inputs().indices().unwrap();
        tutti_graph_spec::Port::new(key, index)
    });
    let (graph, draft) = with_event_delay(DelaySite::Output(port.unwrap()));
    assert_eq!(
        Plan::verify(&graph, draft).unwrap_err(),
        VerifyError::UnknownDelaySite { at: at(3, 0) }
    );
}

#[test]
fn a_delay_of_exactly_the_longest_length_is_accepted_and_one_frame_more_is_refused() {
    let (graph, mut draft) = diamond();
    mix_delay(&mut draft).length = MAX_LATENCY.samples();
    Plan::verify(&graph, draft).unwrap();
    let error = refuse(|draft| {
        mix_delay(draft).length = Samples::new(MAX_LATENCY.samples().get() + 1);
    });
    assert_eq!(
        error,
        VerifyError::DelayLength {
            at: at(3, 0),
            expected: MAX_LATENCY.samples().get(),
            found: MAX_LATENCY.samples().get() + 1,
        }
    );
    let error = refuse(|draft| mix_delay(draft).length = Samples::new(usize::MAX));
    assert!(matches!(
        error,
        VerifyError::DelayLength {
            found: usize::MAX,
            ..
        }
    ));
}

// EventCapacity: a sum is a capacity.

/// The diamond with an event sum of `sources` copies of `e0` that writes a value of capacity `out`.
fn with_wide_event_sum(sources: usize, out: usize) -> (tutti_graph_spec::Graph, Draft) {
    let (graph, mut draft) = diamond();
    let e = tutti_graph_spec::ValueId::<Event>::new;
    let capacity = |events| EventCapacity::new(events).unwrap();
    draft.program.events = [capacity(8), capacity(out)].into();
    draft.events.sizes = [capacity(8), capacity(out)].into();
    draft.events.of_value = [BufferId::new(0), BufferId::new(1)].into();
    let mut ops = ops_of(&mut draft, 3);
    ops.insert(
        0,
        Op::SumEvents(Sum {
            inputs: vec![e(0); sources].into(),
            output: e(1),
        }),
    );
    draft.program.tasks[3].ops = ops.into();
    (graph, draft)
}

#[test]
fn a_sum_of_events_that_totals_exactly_the_ceiling_is_accepted() {
    // 131 072 sources of capacity 8 sum to 1 048 576, which is EventCapacity::MAX.
    let (graph, draft) = with_wide_event_sum(131_072, EventCapacity::MAX.get());
    Plan::verify(&graph, draft).unwrap();
}

#[test]
fn a_sum_of_events_that_totals_past_the_ceiling_is_refused_without_a_panic() {
    let (graph, draft) = with_wide_event_sum(131_073, EventCapacity::MAX.get());
    let error = Plan::verify(&graph, draft).unwrap_err();
    assert_eq!(
        error,
        VerifyError::EventSumCapacity {
            at: at(3, 0),
            total_events: 1_048_584,
        }
    );
}
