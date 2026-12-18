//! The verifier over plans built by hand: one accepted draft and one seeded break for each check.

use crate::fixture::{B, MIX, OUT, SRC, audio_value, diamond};
use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_graph_node::{Alignment, Arrival, AudioInput, Declaration, EventCapacity};
use tutti_graph_spec::{
    AudioSignal, BufferId, Buffers, Delay, DelaySite, Draft, EventSignal, Graph, MAX_LATENCY,
    NodeKey, Operation, OperationId, Plan, Port, PortValues, Process, Program, Signal, Stages, Sum,
    Task, TaskId, VerifyError, Wire,
};
use tutti_units::{Latency, Samples};

fn at(task: u32, index: usize) -> OperationId {
    OperationId {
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
    draft.stages = Stages::new(lens.iter().copied()).unwrap();
}

fn ops_of(draft: &mut Draft, task: usize) -> Vec<Operation> {
    draft.program.tasks[task].operations.to_vec()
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
        VerifyError::ReadBeforeWrite { signal: Signal::Audio, value: 1, writer, reader }
            if writer == at(2, 0) && reader == at(1, 0)
    ));
}

#[test]
fn a_read_in_the_same_stage_as_its_write_is_refused() {
    let error = refuse(|draft| arrange(draft, &[0, 1, 2, 3], &[1, 3]));
    assert!(
        matches!(error, VerifyError::ReadBeforeWrite { .. }),
        "{error}"
    );
}

#[test]
fn a_read_before_its_write_in_one_task_is_refused() {
    let error = refuse(|draft| {
        let mut ops = ops_of(draft, 3);
        ops.swap(0, 1);
        draft.program.tasks[3].operations = ops.into();
    });
    // The sum (now first) reads v3, which the delay (now second) writes.
    assert!(matches!(
        error,
        VerifyError::ReadBeforeWrite { signal: Signal::Audio, value: 3, writer, reader }
            if writer == at(3, 1) && reader == at(3, 0)
    ));
}

#[test]
fn an_op_that_reads_its_own_output_is_refused() {
    let error = refuse(|draft| {
        let mut ops = ops_of(draft, 3);
        ops[1] = Operation::SumAudio(Sum {
            inputs: [audio_value(4), audio_value(2)].into(),
            output: audio_value(4),
        });
        draft.program.tasks[3].operations = ops.into();
    });
    assert!(
        matches!(error, VerifyError::ReadBeforeWrite { .. }),
        "{error}"
    );
}

// Storage: values that share a buffer have disjoint stage intervals.

#[test]
fn two_values_live_in_one_stage_in_one_buffer_are_refused() {
    // v3 and v4 are both written in stage 2.
    let error = refuse(|draft| draft.audio.buffer_of_value[4] = BufferId::new(0));
    assert_eq!(
        error,
        VerifyError::BufferOverlap {
            signal: Signal::Audio,
            buffer: 0,
            first: 3,
            second: 4
        }
    );
}

#[test]
fn a_value_is_live_until_its_last_read() {
    // v1 is written in stage 1 and read in stage 2, so v3 (written in stage 2) cannot take its buffer.
    let error = refuse(|draft| draft.audio.buffer_of_value[3] = BufferId::new(1));
    assert!(matches!(
        error,
        VerifyError::BufferOverlap {
            first: 1,
            second: 3,
            ..
        }
    ));
}

#[test]
fn an_output_value_is_live_to_the_end() {
    // v5 is the output's value, so it is live past stage 2 and overlaps v3 in stage 2.
    let error = refuse(|draft| draft.audio.buffer_of_value[5] = BufferId::new(0));
    assert!(
        matches!(error, VerifyError::BufferOverlap { .. }),
        "{error}"
    );
}

#[test]
fn an_output_value_stays_live_after_the_last_stage() {
    // The output reads v0, which is read last in stage 1; v3 is written in stage 2 into its buffer.
    // The app reads an output after the render, so v0 is live to the end and the share is refused.
    let error = refuse(|draft| draft.program.output_values = [(OUT, Some(audio_value(0)))].into());
    assert!(matches!(
        error,
        VerifyError::BufferOverlap {
            first: 0,
            second: 3,
            ..
        }
    ));
}

#[test]
fn the_instance_slot_of_a_port_is_zero_for_silence_and_the_buffer_plus_one_for_a_value() {
    // The diamond's v3 is in buffer 0 and v4 in buffer 3; its one event value is in buffer 0.
    let (_, draft) = diamond();
    assert_eq!(draft.audio.instance_slot(None), Some(0));
    assert_eq!(draft.audio.instance_slot(Some(audio_value(3))), Some(1));
    assert_eq!(draft.audio.instance_slot(Some(audio_value(4))), Some(4));
    assert_eq!(draft.audio.instance_slot(Some(audio_value(6))), None);
    let event = tutti_graph_spec::ValueId::<EventSignal>::new;
    assert_eq!(draft.events.instance_slot(None), Some(0));
    assert_eq!(draft.events.instance_slot(Some(event(0))), Some(1));
    assert_eq!(draft.events.instance_slot(Some(event(1))), None);
}

/// The stage interval of each audio value of the diamond, by hand: written in the stage of its
/// task, last read in the stage of its last reader, the output's value to one past the last stage.
const INTERVALS: [(usize, usize); 6] = [(0, 1), (1, 2), (1, 2), (2, 2), (2, 2), (2, 3)];

#[test]
fn every_single_reassignment_is_accepted_exactly_when_the_intervals_are_disjoint() {
    let (graph, draft) = diamond();
    let buffers = draft.audio.buffer_sizes.len() as u32;
    let overlap =
        |a: usize, b: usize| INTERVALS[a].0 <= INTERVALS[b].1 && INTERVALS[b].0 <= INTERVALS[a].1;
    let mut accepted = 0;
    for value in 0..6 {
        for buffer in 0..buffers {
            let mut draft = draft.clone();
            draft.audio.buffer_of_value[value] = BufferId::new(buffer);
            let others = draft.audio.buffer_of_value.clone();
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
        draft.program.tasks[3].operations = ops.into();
    });
    assert_eq!(error, VerifyError::MissingProcess { node: MIX });
}

#[test]
fn a_second_process_of_a_node_rewrites_its_values_and_is_refused() {
    let error = refuse(|draft| {
        let mut ops = ops_of(draft, 2);
        ops.extend(ops_of(draft, 2));
        draft.program.tasks[2].operations = ops.into();
    });
    assert!(
        matches!(error, VerifyError::DuplicateWriter { signal: Signal::Audio, value: 2, first, second }
        if first == at(2, 0) && second == at(2, 1))
    );
}

/// A node with one input and no output runs, and runs once: a draft with two ops for it is refused.
#[test]
fn a_node_with_no_outputs_has_exactly_one_process() {
    let sink = Declaration::new(Latency::ZERO)
        .audio_input(ChannelMap::MONO)
        .build()
        .unwrap();
    let mut graph = Graph::new();
    graph.add_node(NodeKey::new(1), sink).unwrap();
    let process = || {
        Operation::Process(Process::new(
            NodeKey::new(1),
            Arrival::ZERO,
            PortValues::new([None], []),
            PortValues::new([], []),
        ))
    };
    let draft = |ops: Vec<Operation>| {
        Draft::new(
            Program::new([Task::new(ops)], [], [], []),
            Stages::new([1]).unwrap(),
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
        draft.program.tasks[3].operations = ops.into();
    });
    assert_eq!(
        error,
        VerifyError::MissingWriter {
            signal: Signal::Audio,
            value: 3
        }
    );
}

#[test]
fn a_missing_sum_leaves_its_value_without_a_writer() {
    let error = refuse(|draft| {
        let mut ops = ops_of(draft, 3);
        ops.remove(1);
        draft.program.tasks[3].operations = ops.into();
    });
    assert_eq!(
        error,
        VerifyError::MissingWriter {
            signal: Signal::Audio,
            value: 4
        }
    );
}

#[test]
fn a_value_nobody_writes_is_refused() {
    let error = refuse(|draft| {
        draft.program.audio_widths = [
            draft.program.audio_widths.to_vec(),
            vec![ChannelCount::STEREO],
        ]
        .concat()
        .into();
        draft.audio.buffer_of_value =
            [draft.audio.buffer_of_value.to_vec(), vec![BufferId::new(0)]]
                .concat()
                .into();
    });
    assert_eq!(
        error,
        VerifyError::MissingWriter {
            signal: Signal::Audio,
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
            Operation::SumAudio(Sum {
                inputs: [audio_value(1)].into(),
                output: audio_value(3),
            }),
        );
        draft.program.tasks[3].operations = ops.into();
    });
    assert!(matches!(
        error,
        VerifyError::DuplicateWriter { signal: Signal::Audio, value: 3, first, second }
            if first == at(3, 0) && second == at(3, 1)
    ));
}

#[test]
fn an_id_out_of_range_is_refused() {
    let error = refuse(|draft| {
        let mut ops = ops_of(draft, 3);
        ops[1] = Operation::SumAudio(Sum {
            inputs: [audio_value(3), audio_value(99)].into(),
            output: audio_value(4),
        });
        draft.program.tasks[3].operations = ops.into();
    });
    assert_eq!(
        error,
        VerifyError::UnknownValue {
            at: at(3, 1),
            signal: Signal::Audio,
            value: 99
        }
    );
}

#[test]
fn a_buffer_of_the_wrong_size_is_refused() {
    let error = refuse(|draft| draft.audio.buffer_sizes[0] = ChannelCount::MONO);
    assert!(matches!(
        error,
        VerifyError::BufferSize {
            signal: Signal::Audio,
            value: 0,
            buffer: 0,
            expected: 2,
            found: 1
        }
    ));
}

#[test]
fn a_buffer_that_does_not_exist_is_refused() {
    let error = refuse(|draft| draft.audio.buffer_of_value[2] = BufferId::new(40));
    assert_eq!(
        error,
        VerifyError::UnknownBuffer {
            signal: Signal::Audio,
            value: 2,
            buffer: 40
        }
    );
}

#[test]
fn a_port_whose_value_is_not_of_the_declared_width_is_refused() {
    // a's output port is stereo; make its value and the value's buffer mono.
    let error = refuse(|draft| {
        draft.program.audio_widths[1] = ChannelCount::MONO;
        draft.audio.buffer_sizes[1] = ChannelCount::MONO;
    });
    assert!(matches!(
        error,
        VerifyError::ProcessPortBufferSize {
            expected: 2,
            found: 1,
            ..
        }
    ));
}

#[test]
fn an_event_output_of_the_wrong_capacity_is_refused() {
    let error = refuse(|draft| {
        draft.program.event_capacities[0] = EventCapacity::new(4).unwrap();
        draft.events.buffer_sizes[0] = EventCapacity::new(4).unwrap();
    });
    assert!(matches!(
        error,
        VerifyError::ProcessPortBufferSize {
            expected: 8,
            found: 4,
            ..
        }
    ));
}

#[test]
fn a_silence_buffer_narrower_than_its_port_is_refused() {
    // src's audio input is unwired, so it reads the silence buffer.
    let error = refuse(|draft| draft.silence_width = ChannelCount::MONO);
    assert!(matches!(
        error,
        VerifyError::SilenceWidth {
            expected: 2,
            silence_width: 1,
            ..
        }
    ));
}

#[test]
fn a_process_with_the_wrong_number_of_ports_is_refused() {
    let error = refuse(|draft| {
        let mut ops = ops_of(draft, 1);
        let Operation::Process(process) = &mut ops[0] else {
            unreachable!()
        };
        process.audio.inputs = [].into();
        draft.program.tasks[1].operations = ops.into();
    });
    assert!(matches!(
        error,
        VerifyError::ProcessPortCount {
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
            let Operation::Process(process) = &mut ops[0] else {
                unreachable!()
            };
            process.node = key;
            draft.program.tasks[1].operations = ops.into();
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
    let error = refuse(|draft| draft.program.output_values = [(NodeKey::new(6), None)].into());
    assert_eq!(error, VerifyError::OutputKeyMismatch);
    let error = refuse(|draft| draft.program.output_values = [].into());
    assert_eq!(error, VerifyError::OutputKeyMismatch);
}

#[test]
fn an_output_of_the_wrong_width_is_refused() {
    let (mut graph, draft) = diamond();
    graph.remove(OUT).unwrap();
    graph.add_output(OUT, ChannelMap::MONO).unwrap();
    let error = Plan::verify(&graph, draft).unwrap_err();
    assert_eq!(
        error,
        VerifyError::OutputBufferSize {
            output: OUT,
            expected: 1,
            found: 2
        }
    );
}

#[test]
fn an_output_that_reads_a_missing_value_is_refused() {
    let error = refuse(|draft| draft.program.output_values = [(OUT, Some(audio_value(77)))].into());
    assert!(matches!(error, VerifyError::UnknownOutputValue { output, .. } if output == OUT));
}

/// The diamond with an event sum of `e0` twice, writing a value of capacity `out`.
fn with_event_sum(out: usize) -> (Graph, Draft) {
    let (graph, mut draft) = diamond();
    let e = tutti_graph_spec::ValueId::<EventSignal>::new;
    let capacity = |events| EventCapacity::new(events).unwrap();
    draft.program.event_capacities = [capacity(8), capacity(out)].into();
    draft.events.buffer_sizes = [capacity(8), capacity(out)].into();
    draft.events.buffer_of_value = [BufferId::new(0), BufferId::new(1)].into();
    let mut ops = ops_of(&mut draft, 3);
    ops.insert(
        0,
        Operation::SumEvents(Sum {
            inputs: [e(0), e(0)].into(),
            output: e(1),
        }),
    );
    draft.program.tasks[3].operations = ops.into();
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
        VerifyError::OperationBufferSize {
            signal: Signal::Event,
            expected: 16,
            found: 8,
            ..
        }
    ));
}

#[test]
fn the_stages_must_count_the_tasks_of_the_program() {
    let error = refuse(|draft| arrange(draft, &[0, 1, 2, 3], &[1, 2]));
    assert_eq!(
        error,
        VerifyError::TaskCountMismatch {
            program_tasks: 4,
            stage_tasks: 3
        }
    );
    let error = refuse(|draft| arrange(draft, &[0, 1, 2, 3], &[1, 2, 1, 1]));
    assert_eq!(
        error,
        VerifyError::TaskCountMismatch {
            program_tasks: 4,
            stage_tasks: 5
        }
    );
}

#[test]
fn the_first_failing_check_is_the_error() {
    // A draft that breaks all three: the well-formed check names it.
    let error = refuse(|draft| {
        arrange(draft, &[0, 3, 1, 2], &[1, 1, 2]);
        draft.audio.buffer_of_value[4] = BufferId::new(0);
        draft.program.output_values = [].into();
    });
    assert_eq!(error, VerifyError::OutputKeyMismatch);
    let error = refuse(|draft| {
        arrange(draft, &[0, 3, 1, 2], &[1, 1, 2]);
        draft.audio.buffer_of_value[4] = BufferId::new(0);
    });
    assert!(
        matches!(error, VerifyError::ReadBeforeWrite { .. }),
        "{error}"
    );
    // Timing is checked last: a draft with a wrong alignment and a shared buffer is refused for the
    // buffer.
    let error = refuse(|draft| {
        draft.alignment = Alignment::ZERO;
        draft.audio.buffer_of_value[4] = BufferId::new(0);
    });
    assert!(
        matches!(error, VerifyError::BufferOverlap { .. }),
        "{error}"
    );
}

// Delays: one op for each site, at a site of the graph, of one size and a bounded length.

/// The delay op of the diamond: the first op of the mix's task, the delay of the wire from `a`.
fn mix_delay(draft: &mut Draft) -> &mut Delay<AudioSignal> {
    let Operation::DelayAudio(delay) = &mut draft.program.tasks[3].operations[0] else {
        unreachable!()
    };
    delay
}

/// The diamond with a seventh audio value, `v6`, of the width `size` in a buffer of its own.
fn with_extra_value(size: ChannelCount) -> (Graph, Draft) {
    let (graph, mut draft) = diamond();
    draft.program.audio_widths = [draft.program.audio_widths.to_vec(), vec![size]]
        .concat()
        .into();
    draft.audio.buffer_sizes = [draft.audio.buffer_sizes.to_vec(), vec![size]]
        .concat()
        .into();
    draft.audio.buffer_of_value = [draft.audio.buffer_of_value.to_vec(), vec![BufferId::new(5)]]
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
        VerifyError::OperationBufferSize {
            at: at(3, 0),
            signal: Signal::Audio,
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
    ops.push(Operation::DelayAudio(Delay {
        input: audio_value(5),
        output: audio_value(6),
        site,
        length: Samples::new(1),
    }));
    draft.program.tasks[3].operations = ops.into();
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
        to.node = NodeKey::new(99);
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
            Wire::Audio { to, .. } if to.node == MIX => Some(to),
            _ => None,
        })
        .unwrap();
    mix_delay(&mut draft).site = DelaySite::Output(wire);
    assert_eq!(
        Plan::verify(&graph, draft).unwrap_err(),
        VerifyError::UnknownDelaySite { at: at(3, 0) }
    );
}

/// The diamond with a delay of `e0` into a second event value, at `site`, of `length` frames.
fn with_event_delay(site: DelaySite, length: usize) -> (Graph, Draft) {
    let (graph, mut draft) = diamond();
    let e = tutti_graph_spec::ValueId::<EventSignal>::new;
    let capacity = EventCapacity::new(8).unwrap();
    draft.program.event_capacities = [capacity, capacity].into();
    draft.events.buffer_sizes = [capacity, capacity].into();
    draft.events.buffer_of_value = [BufferId::new(0), BufferId::new(1)].into();
    let mut ops = ops_of(&mut draft, 3);
    ops.insert(
        0,
        Operation::DelayEvents(Delay {
            input: e(0),
            output: e(1),
            site,
            length: Samples::new(length),
        }),
    );
    draft.program.tasks[3].operations = ops.into();
    (graph, draft)
}

#[test]
fn an_event_delay_at_an_audio_wire_is_refused() {
    let (graph, _) = diamond();
    let wire = graph
        .wires()
        .find(|w| matches!(w, Wire::Audio { .. }))
        .unwrap();
    let (graph, draft) = with_event_delay(DelaySite::Wire(wire), 0);
    assert_eq!(
        Plan::verify(&graph, draft).unwrap_err(),
        VerifyError::UnknownDelaySite { at: at(3, 0) }
    );
}

#[test]
fn an_event_delay_is_checked_at_an_event_wire_and_refused_at_an_output_port() {
    let (graph, _) = diamond();
    let event = graph
        .wires()
        .find(|w| matches!(w, Wire::Event { .. }))
        .unwrap();
    // The wire joins two nodes that arrive together, so it needs no delay.
    let (graph, draft) = with_event_delay(DelaySite::Wire(event), 0);
    assert_eq!(
        Plan::verify(&graph, draft).unwrap_err(),
        VerifyError::UnneededDelay {
            at: at(3, 0),
            site: DelaySite::Wire(event)
        }
    );
    let (graph, draft) = with_event_delay(DelaySite::Wire(event), 1);
    assert_eq!(
        Plan::verify(&graph, draft).unwrap_err(),
        VerifyError::DelayLength {
            at: at(3, 0),
            expected: 0,
            found: 1
        }
    );
    // An output has no event port: its audio port is no site of an event delay.
    let port = graph.outputs().next().map(|(key, declaration)| {
        let [index] = declaration.audio_inputs().indices().unwrap();
        Port::new(key, index)
    });
    let (graph, draft) = with_event_delay(DelaySite::Output(port.unwrap()), 0);
    assert_eq!(
        Plan::verify(&graph, draft).unwrap_err(),
        VerifyError::UnknownDelaySite { at: at(3, 0) }
    );
}

// Timing: arrivals, delay lengths and the alignment equal what the graph gives.

#[test]
fn a_process_with_the_wrong_arrival_is_refused() {
    // The mix arrives at 64, after the delayed wire from `a`; `src` arrives at 0.
    for (task, node, wrong) in [(3, MIX, 63), (3, MIX, 65), (3, MIX, 0), (0, SRC, 1)] {
        let error = refuse(|draft| {
            let index = draft.program.tasks[task].operations.len() - 1;
            let mut ops = ops_of(draft, task);
            let Operation::Process(process) = &mut ops[index] else {
                unreachable!()
            };
            process.arrival = Arrival::new(Samples::new(wrong));
            draft.program.tasks[task].operations = ops.into();
        });
        assert_eq!(
            error,
            VerifyError::ProcessArrival {
                at: at(u32::try_from(task).unwrap(), if task == 3 { 2 } else { 0 }),
                node,
                expected: if task == 3 { 64 } else { 0 },
                found: wrong,
            }
        );
    }
}

#[test]
fn a_delay_of_the_wrong_length_is_refused() {
    // The wire from `a` to the mix needs 64 frames.
    for wrong in [0, 63, 65, usize::MAX] {
        let error = refuse(|draft| mix_delay(draft).length = Samples::new(wrong));
        assert_eq!(
            error,
            VerifyError::DelayLength {
                at: at(3, 0),
                expected: 64,
                found: wrong
            }
        );
    }
}

#[test]
fn a_delay_on_a_wire_leaves_out_the_latency_of_its_source() {
    // `b` has latency 64 and the mix arrives at 64, so the wire from `b` needs no delay at all.
    let (graph, mut draft) = diamond();
    let wire = graph
        .wires()
        .find(|w| matches!(w, Wire::Audio { from, to } if from.node == B && to.node == MIX))
        .unwrap();
    let delay = mix_delay(&mut draft);
    delay.site = DelaySite::Wire(wire);
    delay.length = Samples::ZERO;
    // Nothing needs a delay on this wire: even a zero-length one is refused.
    assert_eq!(
        Plan::verify(&graph, draft.clone()).unwrap_err(),
        VerifyError::UnneededDelay {
            at: at(3, 0),
            site: DelaySite::Wire(wire)
        }
    );
    mix_delay(&mut draft).length = Samples::new(64);
    assert_eq!(
        Plan::verify(&graph, draft).unwrap_err(),
        VerifyError::DelayLength {
            at: at(3, 0),
            expected: 0,
            found: 64
        }
    );
}

#[test]
fn a_wrong_alignment_is_refused() {
    // The mix arrives at 64 and has latency 0, so the output arrives at 64.
    for wrong in [0, 63, 65] {
        let error = refuse(|draft| draft.alignment = Alignment::new(Samples::new(wrong)));
        assert_eq!(
            error,
            VerifyError::OutputAlignment {
                expected: 64,
                found: wrong
            }
        );
    }
}

#[test]
fn a_delay_at_an_output_is_the_alignment_less_the_arrival_of_the_output() {
    // `slow` (latency 100) feeds one output and `fast` (latency 0) the other: the outputs align to
    // 100, so the one `fast` feeds is delayed by 100.
    for found in [99, 100, 101] {
        let (graph, draft) = two_outputs(Some(found));
        let verdict = Plan::verify(&graph, draft);
        if found == 100 {
            verdict.unwrap();
        } else {
            assert_eq!(
                verdict.unwrap_err(),
                VerifyError::DelayLength {
                    at: at(2, 0),
                    expected: 100,
                    found
                }
            );
        }
    }
}

#[test]
fn a_delay_as_long_as_the_budget_is_accepted_and_one_frame_more_is_refused() {
    // A node of the longest latency and one of none feed one output: the wire from the second is
    // delayed by exactly the budget.
    let longest = MAX_LATENCY.samples().get();
    let (graph, draft) = budget_wide(Some(longest));
    Plan::verify(&graph, draft).unwrap();
    for found in [longest + 1, usize::MAX] {
        let (graph, draft) = budget_wide(Some(found));
        assert_eq!(
            Plan::verify(&graph, draft).unwrap_err(),
            VerifyError::DelayLength {
                at: at(2, 0),
                expected: longest,
                found
            }
        );
    }
}

#[test]
fn a_needed_wire_delay_that_is_missing_is_refused() {
    let (graph, draft) = budget_wide(None);
    assert_eq!(
        Plan::verify(&graph, draft).unwrap_err(),
        VerifyError::MissingDelay {
            site: DelaySite::Wire(
                graph
                    .wires()
                    .find(|w| matches!(w, Wire::Audio { from, .. } if from.node == NodeKey::new(2)))
                    .unwrap()
            ),
            length: MAX_LATENCY.samples().get(),
        }
    );
}

#[test]
fn a_needed_output_delay_that_is_missing_is_refused() {
    let (graph, draft) = two_outputs(None);
    let VerifyError::MissingDelay {
        site: DelaySite::Output(port),
        length: 100,
    } = Plan::verify(&graph, draft).unwrap_err()
    else {
        panic!("expected a missing output delay");
    };
    assert_eq!(port.node, NodeKey::new(11));
}

#[test]
fn a_needed_event_delay_that_is_missing_is_refused() {
    // `slow` (latency 100) feeds `sink` audio and `fast` (latency 0) feeds it events, so the event
    // wire is 100 frames early.
    let mut graph = Graph::new();
    let (slow, fast, sink) = (NodeKey::new(1), NodeKey::new(2), NodeKey::new(3));
    graph.add_node(slow, source(100)).unwrap();
    let emitter = Declaration::new(Latency::ZERO)
        .event_output(EventCapacity::new(4).unwrap())
        .build()
        .unwrap();
    let [events_out] = emitter.event_outputs().indices().unwrap();
    graph.add_node(fast, emitter).unwrap();
    let receiver = Declaration::new(Latency::ZERO)
        .audio_input(ChannelMap::MONO)
        .event_input()
        .build()
        .unwrap();
    let [audio_in] = receiver.audio_inputs().indices().unwrap();
    let [events_in] = receiver.event_inputs().indices().unwrap();
    graph.add_node(sink, receiver).unwrap();
    graph
        .connect(wire_from(&graph, slow, Port::new(sink, audio_in)))
        .unwrap();
    let event_wire = Wire::Event {
        from: Port::new(fast, events_out),
        to: Port::new(sink, events_in),
    };
    graph.connect(event_wire).unwrap();
    let draft = |with_delay: bool| {
        let e = tutti_graph_spec::ValueId::<EventSignal>::new;
        let capacity = EventCapacity::new(4).unwrap();
        let mut ops = Vec::new();
        let mut read = e(0);
        if with_delay {
            ops.push(Operation::DelayEvents(Delay {
                input: e(0),
                output: e(1),
                site: DelaySite::Wire(event_wire),
                length: Samples::new(100),
            }));
            read = e(1);
        }
        ops.push(Operation::Process(Process::new(
            sink,
            Arrival::new(Samples::new(100)),
            PortValues::new([Some(audio_value(0))], []),
            PortValues::new([Some(read)], []),
        )));
        let events = if with_delay { 2 } else { 1 };
        Draft::new(
            Program::new(
                [
                    Task::new([source_process(slow, 0, 0)]),
                    Task::new([Operation::Process(Process::new(
                        fast,
                        Arrival::ZERO,
                        PortValues::new([], []),
                        PortValues::new([], [e(0)]),
                    ))]),
                    Task::new(ops),
                ],
                [ChannelCount::MONO],
                vec![capacity; events],
                [],
            ),
            Stages::new([2, 1]).unwrap(),
            Buffers::new([BufferId::new(0)], [ChannelCount::MONO]),
            Buffers::new(
                (0..events).map(|v| BufferId::new(u32::try_from(v).unwrap())),
                vec![capacity; events],
            ),
            ChannelCount::MONO,
            Alignment::ZERO,
        )
    };
    Plan::verify(&graph, draft(true)).unwrap();
    assert_eq!(
        Plan::verify(&graph, draft(false)).unwrap_err(),
        VerifyError::MissingDelay {
            site: DelaySite::Wire(event_wire),
            length: 100
        }
    );
}

/// A node with one mono output and the latency `frames`.
fn source(frames: usize) -> Declaration {
    Declaration::new(Latency::new(Samples::new(frames)))
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap()
}

/// The process of the source `node`, which writes `value`.
fn source_process(node: NodeKey, arrival: usize, value: u32) -> Operation {
    Operation::Process(Process::new(
        node,
        Arrival::new(Samples::new(arrival)),
        PortValues::new([], [audio_value(value)]),
        PortValues::new([], []),
    ))
}

/// The wire from the one output port of the source `from` to the input port `to`.
fn wire_from(graph: &Graph, from: NodeKey, to: Port<AudioInput>) -> Wire {
    let [out] = graph
        .declaration(from)
        .unwrap()
        .audio_outputs()
        .indices()
        .unwrap();
    Wire::Audio {
        from: Port::new(from, out),
        to,
    }
}

/// A draft of `values` mono values, each in a buffer of its own, of the tasks `tasks`, cut into the
/// stages `lens`, with the alignment `alignment`.
fn mono_draft(
    values: usize,
    tasks: Vec<Task>,
    lens: &[usize],
    outputs: Vec<(NodeKey, Option<tutti_graph_spec::ValueId<AudioSignal>>)>,
    alignment: usize,
) -> Draft {
    Draft::new(
        Program::new(tasks, vec![ChannelCount::MONO; values], [], outputs),
        Stages::new(lens.iter().copied()).unwrap(),
        Buffers::new(
            (0..values).map(|v| BufferId::new(u32::try_from(v).unwrap())),
            vec![ChannelCount::MONO; values],
        ),
        Buffers::new([], []),
        ChannelCount::MONO,
        Alignment::new(Samples::new(alignment)),
    )
}

/// `slow` (key 1, latency 100) feeds the output 10 and `fast` (key 2, latency 0) the output 11.
/// The delay of the output 11 has `length` frames, or is left out for `None`.
fn two_outputs(length: Option<usize>) -> (Graph, Draft) {
    let mut graph = Graph::new();
    let (slow, fast) = (NodeKey::new(1), NodeKey::new(2));
    graph.add_node(slow, source(100)).unwrap();
    graph.add_node(fast, source(0)).unwrap();
    let first = graph
        .add_output(NodeKey::new(10), ChannelMap::MONO)
        .unwrap();
    let second = graph
        .add_output(NodeKey::new(11), ChannelMap::MONO)
        .unwrap();
    graph.connect(wire_from(&graph, slow, first)).unwrap();
    graph.connect(wire_from(&graph, fast, second)).unwrap();
    // The wire from `slow` arrives at 100 and the wire from `fast` at 0, and neither wire needs a
    // delay of its own: the outputs' arrivals are 100 and 0.
    let mut tasks = vec![
        Task::new([source_process(slow, 0, 0)]),
        Task::new([source_process(fast, 0, 1)]),
    ];
    let mut stages = vec![2];
    let mut read = audio_value(1);
    if let Some(length) = length {
        tasks.push(Task::new([Operation::DelayAudio(Delay {
            input: audio_value(1),
            output: audio_value(2),
            site: DelaySite::Output(second),
            length: Samples::new(length),
        })]));
        stages.push(1);
        read = audio_value(2);
    }
    let draft = mono_draft(
        read.get() as usize + 1,
        tasks,
        &stages,
        vec![
            (NodeKey::new(10), Some(audio_value(0))),
            (NodeKey::new(11), Some(read)),
        ],
        100,
    );
    (graph, draft)
}

/// `long` (latency: the budget) and `short` (latency 0) feed the output 10; the wire from `short`
/// is delayed by `length` frames, or left undelayed for `None`.
fn budget_wide(length: Option<usize>) -> (Graph, Draft) {
    let mut graph = Graph::new();
    let (long, short) = (NodeKey::new(1), NodeKey::new(2));
    graph
        .add_node(long, source(MAX_LATENCY.samples().get()))
        .unwrap();
    graph.add_node(short, source(0)).unwrap();
    let out = graph
        .add_output(NodeKey::new(10), ChannelMap::MONO)
        .unwrap();
    graph.connect(wire_from(&graph, long, out)).unwrap();
    let short_wire = wire_from(&graph, short, out);
    graph.connect(short_wire).unwrap();
    let mut ops = Vec::new();
    let mut read = audio_value(1);
    if let Some(length) = length {
        ops.push(Operation::DelayAudio(Delay {
            input: audio_value(1),
            output: audio_value(2),
            site: DelaySite::Wire(short_wire),
            length: Samples::new(length),
        }));
        read = audio_value(2);
    }
    let sum = audio_value(ops.len() as u32 + 2);
    ops.push(Operation::SumAudio(Sum {
        inputs: [audio_value(0), read].into(),
        output: sum,
    }));
    let draft = mono_draft(
        sum.get() as usize + 1,
        vec![
            Task::new([source_process(long, 0, 0)]),
            Task::new([source_process(short, 0, 1)]),
            Task::new(ops),
        ],
        &[2, 1],
        vec![(NodeKey::new(10), Some(sum))],
        MAX_LATENCY.samples().get(),
    );
    (graph, draft)
}

// EventCapacity: a sum is a capacity.

/// The diamond with an event sum of `sources` copies of `e0` that writes a value of capacity `out`.
fn with_wide_event_sum(sources: usize, out: usize) -> (Graph, Draft) {
    let (graph, mut draft) = diamond();
    let e = tutti_graph_spec::ValueId::<EventSignal>::new;
    let capacity = |events| EventCapacity::new(events).unwrap();
    draft.program.event_capacities = [capacity(8), capacity(out)].into();
    draft.events.buffer_sizes = [capacity(8), capacity(out)].into();
    draft.events.buffer_of_value = [BufferId::new(0), BufferId::new(1)].into();
    let mut ops = ops_of(&mut draft, 3);
    ops.insert(
        0,
        Operation::SumEvents(Sum {
            inputs: vec![e(0); sources].into(),
            output: e(1),
        }),
    );
    draft.program.tasks[3].operations = ops.into();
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
