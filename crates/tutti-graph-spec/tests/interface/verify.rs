//! The verifier over plans built by hand: one accepted plan and one seeded break for each check.

use crate::fixture::{A, B, MIX, OUT, SRC, audio_value, diamond};
use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_graph_node::{Alignment, Arrival, EventCapacity};
use tutti_graph_spec::{
    Arena, Audio, AudioDelayKey, BufferId, Delay, Event, Input, Join, MAX_LATENCY, NodeIndex,
    NodeKey, Op, OpAt, Plan, Schedule, TaskId, ValueKind, ValueRef, VerifiedPlan, VerifyError,
    Wire,
};
use tutti_units::Samples;

fn at(task: u32, op: usize) -> OpAt {
    OpAt {
        task: TaskId::new(task),
        op,
    }
}

fn audio(id: u32) -> ValueRef {
    ValueRef {
        kind: ValueKind::Audio,
        id,
    }
}

/// The error `verify` gives for the diamond's plan after `mutate`.
fn refuse(mutate: impl FnOnce(&mut Plan)) -> VerifyError {
    let (graph, mut plan) = diamond();
    mutate(&mut plan);
    VerifiedPlan::verify(&graph, plan).unwrap_err()
}

/// Stores the tasks of `plan` in the order `order` lists (by their place in the diamond) and cuts
/// them into stages of the lengths `lens`.
fn arrange(plan: &mut Plan, order: &[usize], lens: &[usize]) {
    let tasks: Vec<_> = order
        .iter()
        .map(|&t| plan.program.tasks[t].clone())
        .collect();
    plan.program.tasks = tasks.into();
    plan.schedule = Schedule::new(lens.iter().copied()).unwrap();
}

fn ops_of(plan: &mut Plan, task: usize) -> Vec<Op> {
    plan.program.tasks[task].ops.to_vec()
}

#[test]
fn a_correct_plan_is_accepted() {
    let (graph, plan) = diamond();
    let verified = VerifiedPlan::verify(&graph, plan.clone()).unwrap();
    assert_eq!(verified.plan(), &plan);
}

#[test]
fn a_correct_plan_in_another_order_within_a_stage_is_accepted() {
    let (graph, mut plan) = diamond();
    arrange(&mut plan, &[0, 2, 1, 3], &[1, 2, 1]);
    VerifiedPlan::verify(&graph, plan).unwrap();
}

// Order: a read after its write.

#[test]
fn a_read_in_an_earlier_stage_than_its_write_is_refused() {
    // The tasks run as the diamond's 0, 3, 1, 2: the writer of v1 is now at position 2 and its
    // reader, the mix, at position 1.
    let error = refuse(|plan| arrange(plan, &[0, 3, 1, 2], &[1, 1, 2]));
    assert!(matches!(
        error,
        VerifyError::ReadBeforeWrite { value, writer, reader }
            if value == audio(1) && writer == at(2, 0) && reader == at(1, 0)
    ));
}

#[test]
fn a_read_in_the_same_stage_as_its_write_is_refused() {
    let error = refuse(|plan| arrange(plan, &[0, 1, 2, 3], &[1, 3]));
    assert!(
        matches!(error, VerifyError::ReadBeforeWrite { .. }),
        "{error}"
    );
}

#[test]
fn a_read_before_its_write_in_one_task_is_refused() {
    let error = refuse(|plan| {
        let mut ops = ops_of(plan, 3);
        ops.swap(0, 1);
        plan.program.tasks[3].ops = ops.into();
    });
    // The join (now first) reads v3, which the align (now second) writes.
    assert!(matches!(
        error,
        VerifyError::ReadBeforeWrite { value, writer, reader }
            if value == audio(3) && writer == at(3, 1) && reader == at(3, 0)
    ));
}

#[test]
fn an_op_that_reads_its_own_output_is_refused() {
    let error = refuse(|plan| {
        let mut ops = ops_of(plan, 3);
        ops[1] = Op::JoinAudio(Join {
            sources: [audio_value(4), audio_value(2)].into(),
            out: audio_value(4),
        });
        plan.program.tasks[3].ops = ops.into();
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
    let error = refuse(|plan| plan.slots.audio.of_value[4] = BufferId::new(1));
    assert!(matches!(
        error,
        VerifyError::SharedBuffer { kind: ValueKind::Audio, buffer: 1, first, second }
            if first == audio(3) && second == audio(4)
    ));
}

#[test]
fn a_value_is_live_until_its_last_read() {
    // v1 is written in stage 1 and read in stage 2, so v3 (written in stage 2) cannot take its buffer.
    let error = refuse(|plan| plan.slots.audio.of_value[3] = BufferId::new(2));
    assert!(matches!(
        error,
        VerifyError::SharedBuffer { first, second, .. } if first == audio(1) && second == audio(3)
    ));
}

#[test]
fn an_output_value_is_live_to_the_end() {
    // v5 is the output's value, so it is live past stage 2 and overlaps v3 in stage 2.
    let error = refuse(|plan| plan.slots.audio.of_value[5] = BufferId::new(1));
    assert!(matches!(error, VerifyError::SharedBuffer { .. }), "{error}");
}

#[test]
fn an_output_value_stays_live_after_the_last_stage() {
    // The output reads v0, which is read last in stage 1; v3 is written in stage 2 into its buffer.
    // The app reads an output after the render, so v0 is live to the end and the share is refused.
    let error = refuse(|plan| plan.program.outputs = [(OUT, Input::Value(audio_value(0)))].into());
    assert!(matches!(
        error,
        VerifyError::SharedBuffer { first, second, .. } if first == audio(0) && second == audio(3)
    ));
}

#[test]
fn a_value_in_the_idle_buffer_is_refused() {
    let error = refuse(|plan| plan.slots.audio.of_value[0] = Arena::<Audio>::idle());
    assert_eq!(error, VerifyError::ValueInIdleBuffer { value: audio(0) });
}

#[test]
fn an_event_value_in_the_idle_buffer_is_refused() {
    let error = refuse(|plan| {
        plan.slots.events.sizes[0] = EventCapacity::new(8);
        plan.slots.events.of_value[0] = Arena::<Event>::idle();
    });
    assert!(
        matches!(error, VerifyError::ValueInIdleBuffer { value } if value.kind == ValueKind::Event)
    );
}

/// The stage interval of each audio value of the diamond, by hand: written in the stage of its
/// task, last read in the stage of its last reader, the output's value to one past the last stage.
const INTERVALS: [(usize, usize); 6] = [(0, 1), (1, 2), (1, 2), (2, 2), (2, 2), (2, 3)];

#[test]
fn every_single_reassignment_is_accepted_exactly_when_the_intervals_are_disjoint() {
    let (graph, plan) = diamond();
    let buffers = plan.slots.audio.sizes.len() as u32;
    let overlap =
        |a: usize, b: usize| INTERVALS[a].0 <= INTERVALS[b].1 && INTERVALS[b].0 <= INTERVALS[a].1;
    let mut accepted = 0;
    for value in 0..6 {
        for buffer in 0..buffers {
            let mut plan = plan.clone();
            plan.slots.audio.of_value[value] = BufferId::new(buffer);
            let others = plan.slots.audio.of_value.clone();
            let safe = buffer != 0
                && (0..6).all(|other| {
                    other == value
                        || others[other] != BufferId::new(buffer)
                        || !overlap(value, other)
                });
            let verdict = VerifiedPlan::verify(&graph, plan);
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
    let error = refuse(|plan| {
        let mut ops = ops_of(plan, 3);
        ops.pop();
        plan.program.tasks[3].ops = ops.into();
    });
    assert_eq!(error, VerifyError::MissingProcess { node: MIX });
}

#[test]
fn a_second_process_of_a_node_rewrites_its_values_and_is_refused() {
    let error = refuse(|plan| {
        let mut ops = ops_of(plan, 2);
        ops.extend(ops_of(plan, 2));
        plan.program.tasks[2].ops = ops.into();
    });
    assert!(
        matches!(error, VerifyError::TwoWriters { value, first, second }
        if value == audio(2) && first == at(2, 0) && second == at(2, 1))
    );
}

/// A node with one input and no output runs, and runs once: a plan with two ops for it is refused.
#[test]
fn a_node_with_no_outputs_has_exactly_one_process() {
    use tutti_graph_node::Declaration;
    use tutti_graph_spec::{Bindings, Graph, Process, Program, Slots, Tables, Values};
    use tutti_units::Latency;
    let sink = Declaration::new(Latency::ZERO)
        .audio_input(ChannelMap::MONO)
        .build()
        .unwrap();
    let mut graph = Graph::new();
    graph.add(NodeKey::new(1), sink).unwrap();
    let process = || {
        Op::Process(Process::new(
            NodeIndex::new(0),
            Arrival::ZERO,
            Bindings::new([Input::Idle], []),
            Bindings::new([], []),
        ))
    };
    let plan = |ops: Vec<Op>| {
        Plan::new(
            Program::new(
                [NodeKey::new(1)],
                [tutti_graph_spec::Task::new(ops)],
                Tables::new(Values::new([]), []),
                Tables::new(Values::new([]), []),
                [],
            ),
            Slots::new(
                Arena::<Audio>::new([], [ChannelCount::MONO]),
                Arena::<Event>::new([], [None]),
            ),
            Schedule::new([1]).unwrap(),
            Alignment::ZERO,
        )
    };
    VerifiedPlan::verify(&graph, plan(vec![process()])).unwrap();
    let error = VerifiedPlan::verify(&graph, plan(vec![process(), process()])).unwrap_err();
    assert!(
        matches!(error, VerifyError::DuplicateProcess { first, second, .. }
        if first == at(0, 0) && second == at(0, 1))
    );
    let error = VerifiedPlan::verify(&graph, plan(vec![])).unwrap_err();
    assert_eq!(
        error,
        VerifyError::MissingProcess {
            node: NodeKey::new(1)
        }
    );
}

#[test]
fn a_missing_align_leaves_its_value_without_a_writer() {
    let error = refuse(|plan| {
        let mut ops = ops_of(plan, 3);
        ops.remove(0);
        plan.program.tasks[3].ops = ops.into();
    });
    assert_eq!(error, VerifyError::NoWriter { value: audio(3) });
}

#[test]
fn a_missing_join_leaves_its_value_without_a_writer() {
    let error = refuse(|plan| {
        let mut ops = ops_of(plan, 3);
        ops.remove(1);
        plan.program.tasks[3].ops = ops.into();
    });
    assert_eq!(error, VerifyError::NoWriter { value: audio(4) });
}

#[test]
fn a_value_nobody_writes_is_refused() {
    let error = refuse(|plan| {
        plan.program.audio.values.sizes = [
            plan.program.audio.values.sizes.to_vec(),
            vec![ChannelCount::STEREO],
        ]
        .concat()
        .into();
        plan.slots.audio.of_value = [plan.slots.audio.of_value.to_vec(), vec![BufferId::new(1)]]
            .concat()
            .into();
    });
    assert_eq!(error, VerifyError::NoWriter { value: audio(6) });
}

#[test]
fn a_value_with_two_writers_is_refused() {
    let error = refuse(|plan| {
        let mut ops = ops_of(plan, 3);
        ops.insert(
            1,
            Op::JoinAudio(Join {
                sources: [audio_value(1)].into(),
                out: audio_value(3),
            }),
        );
        plan.program.tasks[3].ops = ops.into();
    });
    assert!(matches!(
        error,
        VerifyError::TwoWriters { value, first, second }
            if value == audio(3) && first == at(3, 0) && second == at(3, 1)
    ));
}

#[test]
fn an_id_out_of_range_is_refused() {
    let error = refuse(|plan| {
        let mut ops = ops_of(plan, 3);
        ops[1] = Op::JoinAudio(Join {
            sources: [audio_value(3), audio_value(99)].into(),
            out: audio_value(4),
        });
        plan.program.tasks[3].ops = ops.into();
    });
    assert_eq!(
        error,
        VerifyError::UnknownValue {
            at: at(3, 1),
            value: audio(99)
        }
    );
}

#[test]
fn a_buffer_of_the_wrong_size_is_refused() {
    let error = refuse(|plan| plan.slots.audio.sizes[1] = ChannelCount::MONO);
    assert!(matches!(
        error,
        VerifyError::BufferSize { value, buffer: 1, expected: 2, found: 1 } if value == audio(0)
    ));
}

#[test]
fn a_buffer_that_does_not_exist_is_refused() {
    let error = refuse(|plan| plan.slots.audio.of_value[2] = BufferId::new(40));
    assert_eq!(
        error,
        VerifyError::UnknownBuffer {
            value: audio(2),
            buffer: 40
        }
    );
}

#[test]
fn a_port_whose_value_is_not_of_the_declared_width_is_refused() {
    // a's output port is stereo; make its value and the value's buffer mono.
    let error = refuse(|plan| {
        plan.program.audio.values.sizes[1] = ChannelCount::MONO;
        plan.slots.audio.sizes[2] = ChannelCount::MONO;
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
    let error = refuse(|plan| {
        plan.program.events.values.sizes[0] = EventCapacity::new(4);
        plan.slots.events.sizes[1] = EventCapacity::new(4);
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
    let error = refuse(|plan| plan.slots.audio.sizes[0] = ChannelCount::MONO);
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
    let error = refuse(|plan| {
        let mut ops = ops_of(plan, 1);
        let Op::Process(process) = &mut ops[0] else {
            unreachable!()
        };
        process.audio.inputs = [].into();
        plan.program.tasks[1].ops = ops.into();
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
fn a_process_for_a_node_past_the_table_is_refused() {
    let error = refuse(|plan| {
        let mut ops = ops_of(plan, 1);
        let Op::Process(process) = &mut ops[0] else {
            unreachable!()
        };
        process.node = NodeIndex::new(9);
        plan.program.tasks[1].ops = ops.into();
    });
    assert!(matches!(error, VerifyError::UnknownNode { .. }));
}

#[test]
fn the_node_table_must_be_the_specs_nodes() {
    let error = refuse(|plan| plan.program.nodes = [SRC, A, B].into());
    assert_eq!(error, VerifyError::NodeTable);
    let error = refuse(|plan| plan.program.nodes = [SRC, B, A, MIX].into());
    assert_eq!(error, VerifyError::NodeTable);
}

#[test]
fn the_outputs_must_be_the_specs_outputs() {
    let error = refuse(|plan| plan.program.outputs = [(NodeKey::new(6), Input::Idle)].into());
    assert_eq!(error, VerifyError::OutputTable);
    let error = refuse(|plan| plan.program.outputs = [].into());
    assert_eq!(error, VerifyError::OutputTable);
}

#[test]
fn an_output_of_the_wrong_width_is_refused() {
    let (mut graph, plan) = diamond();
    graph.remove(OUT).unwrap();
    graph.add_output(OUT, ChannelMap::MONO).unwrap();
    let error = VerifiedPlan::verify(&graph, plan).unwrap_err();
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
    let error = refuse(|plan| plan.program.outputs = [(OUT, Input::Value(audio_value(77)))].into());
    assert!(matches!(error, VerifyError::UnknownOutputValue { output, .. } if output == OUT));
}

/// The diamond with an event join of `e0` twice, writing a value of capacity `out`.
fn with_event_join(out: usize) -> (tutti_graph_spec::Graph, Plan) {
    let (graph, mut plan) = diamond();
    let e = tutti_graph_spec::ValueId::<Event>::new;
    plan.program.events.values.sizes = [EventCapacity::new(8), EventCapacity::new(out)].into();
    plan.slots.events.sizes = [None, EventCapacity::new(8), EventCapacity::new(out)].into();
    plan.slots.events.of_value = [BufferId::new(1), BufferId::new(2)].into();
    let mut ops = ops_of(&mut plan, 3);
    ops.insert(
        0,
        Op::JoinEvents(Join {
            sources: [e(0), e(0)].into(),
            out: e(1),
        }),
    );
    plan.program.tasks[3].ops = ops.into();
    (graph, plan)
}

#[test]
fn a_join_of_events_holds_the_sum_of_its_sources() {
    let (graph, plan) = with_event_join(16);
    VerifiedPlan::verify(&graph, plan).unwrap();
    let (graph, plan) = with_event_join(8);
    let error = VerifiedPlan::verify(&graph, plan).unwrap_err();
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
fn an_align_must_name_a_delay_and_keep_the_size() {
    let error = refuse(|plan| {
        let mut ops = ops_of(plan, 3);
        let Op::AlignAudio(align) = &mut ops[0] else {
            unreachable!()
        };
        align.delay = tutti_graph_spec::DelayId::new(3);
        plan.program.tasks[3].ops = ops.into();
    });
    assert!(matches!(
        error,
        VerifyError::UnknownDelay {
            kind: ValueKind::Audio,
            delay: 3,
            ..
        }
    ));
}

#[test]
fn a_delay_keyed_by_a_wire_the_graph_lacks_is_refused() {
    let (graph, mut plan) = diamond();
    let Delay {
        key: AudioDelayKey::Wire(wire),
        len,
    } = plan.program.audio.delays[0]
    else {
        unreachable!()
    };
    let Wire::Audio { from, mut to } = wire else {
        unreachable!()
    };
    to.key = NodeKey::new(99);
    let other = Wire::Audio { from, to };
    plan.program.audio.delays[0] = Delay {
        key: AudioDelayKey::Wire(other),
        len,
    };
    let error = VerifiedPlan::verify(&graph, plan).unwrap_err();
    assert_eq!(
        error,
        VerifyError::UnknownDelayKey {
            kind: ValueKind::Audio,
            delay: 0
        }
    );
    let _ = Samples::ZERO;
}

#[test]
fn an_audio_delay_keyed_by_an_event_wire_is_refused() {
    let (graph, mut plan) = diamond();
    let wire = graph
        .wires()
        .find(|w| matches!(w, Wire::Event { .. }))
        .unwrap();
    let len = plan.program.audio.delays[0].len;
    plan.program.audio.delays[0] = Delay {
        key: AudioDelayKey::Wire(wire),
        len,
    };
    assert_eq!(
        VerifiedPlan::verify(&graph, plan).unwrap_err(),
        VerifyError::UnknownDelayKey {
            kind: ValueKind::Audio,
            delay: 0
        }
    );
}

#[test]
fn an_event_delay_keyed_by_an_audio_wire_is_refused() {
    let (graph, mut plan) = diamond();
    let wire = graph
        .wires()
        .find(|w| matches!(w, Wire::Audio { .. }))
        .unwrap();
    plan.program.events.delays = vec![Delay {
        key: wire,
        len: Samples::new(1),
    }]
    .into();
    assert_eq!(
        VerifiedPlan::verify(&graph, plan).unwrap_err(),
        VerifyError::UnknownDelayKey {
            kind: ValueKind::Event,
            delay: 0
        }
    );
}

#[test]
fn the_schedule_must_count_the_tasks_of_the_program() {
    let error = refuse(|plan| arrange(plan, &[0, 1, 2, 3], &[1, 2]));
    assert_eq!(
        error,
        VerifyError::TaskCount {
            program: 4,
            schedule: 3
        }
    );
    let error = refuse(|plan| arrange(plan, &[0, 1, 2, 3], &[1, 2, 1, 1]));
    assert_eq!(
        error,
        VerifyError::TaskCount {
            program: 4,
            schedule: 5
        }
    );
}

#[test]
fn the_first_failing_check_is_the_error() {
    // A plan that breaks all three: the well-formed check names it.
    let error = refuse(|plan| {
        arrange(plan, &[0, 3, 1, 2], &[1, 1, 2]);
        plan.slots.audio.of_value[4] = BufferId::new(1);
        plan.program.nodes = [SRC, A, B].into();
    });
    assert_eq!(error, VerifyError::NodeTable);
    let error = refuse(|plan| {
        arrange(plan, &[0, 3, 1, 2], &[1, 1, 2]);
        plan.slots.audio.of_value[4] = BufferId::new(1);
    });
    assert!(
        matches!(error, VerifyError::ReadBeforeWrite { .. }),
        "{error}"
    );
}

// Delays: one align for each delay line, and a bounded length.

/// The diamond with a second align, of the value `mix.out`, that names delay `delay` and writes a
/// new value in a buffer of its own.
fn with_second_align(delay: u32) -> (tutti_graph_spec::Graph, Plan) {
    let (graph, mut plan) = diamond();
    let v = audio_value;
    plan.program.audio.values = tutti_graph_spec::Values::<Audio>::new([ChannelCount::STEREO; 7]);
    plan.slots.audio.sizes = [ChannelCount::STEREO; 7].into();
    let mut buffers = plan.slots.audio.of_value.to_vec();
    buffers.push(BufferId::new(6));
    plan.slots.audio.of_value = buffers.into();
    let mut ops = ops_of(&mut plan, 3);
    ops.push(Op::AlignAudio(tutti_graph_spec::Align {
        source: v(5),
        out: v(6),
        delay: tutti_graph_spec::DelayId::new(delay),
    }));
    plan.program.tasks[3].ops = ops.into();
    (graph, plan)
}

#[test]
fn two_aligns_that_name_one_delay_are_refused() {
    let (graph, plan) = with_second_align(0);
    let error = VerifiedPlan::verify(&graph, plan).unwrap_err();
    assert_eq!(
        error,
        VerifyError::DelayShared {
            kind: ValueKind::Audio,
            delay: 0,
            first: at(3, 0),
            second: at(3, 3),
        }
    );
}

#[test]
fn a_second_align_naming_a_missing_delay_is_the_unknown_delay_and_not_a_shared_one() {
    // Delay 1 does not exist, so the refusal is the unknown delay and not a shared one.
    let (graph, plan) = with_second_align(1);
    assert!(matches!(
        VerifiedPlan::verify(&graph, plan).unwrap_err(),
        VerifyError::UnknownDelay { delay: 1, .. }
    ));
}

#[test]
fn a_delay_of_exactly_the_longest_length_is_accepted_and_one_frame_more_is_refused() {
    let (graph, mut plan) = diamond();
    plan.program.audio.delays[0].len = MAX_LATENCY.samples();
    VerifiedPlan::verify(&graph, plan).unwrap();
    let error = refuse(|plan| {
        plan.program.audio.delays[0].len = Samples::new(MAX_LATENCY.samples().get() + 1);
    });
    assert_eq!(
        error,
        VerifyError::DelayTooLong {
            kind: ValueKind::Audio,
            delay: 0,
            len: MAX_LATENCY.samples().get() + 1,
        }
    );
    let error = refuse(|plan| plan.program.audio.delays[0].len = Samples::new(usize::MAX));
    assert!(matches!(
        error,
        VerifyError::DelayTooLong {
            len: usize::MAX,
            ..
        }
    ));
}

// EventCapacity: a join's sum is a capacity.

/// The diamond with an event join of `sources` copies of `e0` that writes a value of capacity `out`.
fn with_wide_event_join(sources: usize, out: usize) -> (tutti_graph_spec::Graph, Plan) {
    let (graph, mut plan) = diamond();
    let e = tutti_graph_spec::ValueId::<Event>::new;
    plan.program.events.values.sizes = [EventCapacity::new(8), EventCapacity::new(out)].into();
    plan.slots.events.sizes = [None, EventCapacity::new(8), EventCapacity::new(out)].into();
    plan.slots.events.of_value = [BufferId::new(1), BufferId::new(2)].into();
    let mut ops = ops_of(&mut plan, 3);
    ops.insert(
        0,
        Op::JoinEvents(Join {
            sources: vec![e(0); sources].into(),
            out: e(1),
        }),
    );
    plan.program.tasks[3].ops = ops.into();
    (graph, plan)
}

#[test]
fn a_join_of_events_that_sums_to_exactly_the_ceiling_is_accepted() {
    // 131 072 sources of capacity 8 sum to 1 048 576, which is EventCapacity::MAX.
    let (graph, plan) = with_wide_event_join(131_072, EventCapacity::MAX.get());
    VerifiedPlan::verify(&graph, plan).unwrap();
}

#[test]
fn a_join_of_events_that_sums_past_the_ceiling_is_refused_without_a_panic() {
    let (graph, plan) = with_wide_event_join(131_073, EventCapacity::MAX.get());
    let error = VerifiedPlan::verify(&graph, plan).unwrap_err();
    assert_eq!(
        error,
        VerifyError::JoinCapacity {
            at: at(3, 0),
            sum: 1_048_584,
        }
    );
}
