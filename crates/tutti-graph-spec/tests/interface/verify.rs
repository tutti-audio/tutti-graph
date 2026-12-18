//! The verifier over plans built by hand: one accepted plan and one seeded break for each check.

use crate::fixture::{A, B, MIX, OUT, SRC, audio_value, diamond};
use tutti_buffers::{ChannelCount, ChannelMap};
use tutti_graph_node::{Alignment, Arrival};
use tutti_graph_spec::{
    Arena, Audio, AudioDelayKey, Capacity, Check, Delay, Event, Input, Join, MAX_DELAY, NodeIndex,
    NodeKey, Op, OpAt, Plan, RunId, Schedule, TaskId, ValueKind, ValueRef, VerifiedPlan,
    VerifyError,
};
use tutti_test_support::range_contract::{RangeContract, check_range_contract};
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
    let (spec, mut plan) = diamond();
    mutate(&mut plan);
    VerifiedPlan::verify(&spec, plan).unwrap_err()
}

fn stages(stages: &[&[u32]]) -> Schedule {
    Schedule::new(stages.iter().map(|s| s.iter().map(|&t| TaskId::new(t)))).unwrap()
}

fn ops_of(plan: &mut Plan, task: usize) -> Vec<Op> {
    plan.program.tasks[task].ops.to_vec()
}

#[test]
fn a_correct_plan_is_accepted() {
    let (spec, plan) = diamond();
    let verified = VerifiedPlan::verify(&spec, plan.clone()).unwrap();
    assert_eq!(verified.plan(), &plan);
}

#[test]
fn a_correct_plan_in_another_order_within_a_stage_is_accepted() {
    let (spec, mut plan) = diamond();
    plan.schedule = stages(&[&[0], &[2, 1], &[3]]);
    VerifiedPlan::verify(&spec, plan).unwrap();
}

// Ordered: a read after its write.

#[test]
fn a_read_in_an_earlier_stage_than_its_write_is_refused() {
    let error = refuse(|plan| plan.schedule = stages(&[&[0], &[3], &[1, 2]]));
    assert_eq!(error.check(), Check::Ordered);
    assert!(matches!(
        error,
        VerifyError::ReadBeforeWrite { value, writer, reader }
            if value == audio(1) && writer == at(1, 0) && reader == at(3, 0)
    ));
}

#[test]
fn a_read_in_the_same_stage_as_its_write_is_refused() {
    let error = refuse(|plan| plan.schedule = stages(&[&[0], &[1, 2, 3]]));
    assert_eq!(error.check(), Check::Ordered);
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
    assert_eq!(error.check(), Check::Ordered);
}

// Stored: values that share a run have disjoint stage intervals.

#[test]
fn two_values_live_in_one_stage_in_one_run_are_refused() {
    // v3 and v4 are both written in stage 2.
    let error = refuse(|plan| plan.slots.audio.of_value[4] = RunId::new(1));
    assert_eq!(error.check(), Check::Stored);
    assert!(matches!(
        error,
        VerifyError::SharedRun { kind: ValueKind::Audio, run: 1, first, second }
            if first == audio(3) && second == audio(4)
    ));
}

#[test]
fn a_value_is_live_until_its_last_read() {
    // v1 is written in stage 1 and read in stage 2, so v3 (written in stage 2) cannot take its run.
    let error = refuse(|plan| plan.slots.audio.of_value[3] = RunId::new(2));
    assert!(matches!(
        error,
        VerifyError::SharedRun { first, second, .. } if first == audio(1) && second == audio(3)
    ));
}

#[test]
fn an_output_value_is_live_to_the_end() {
    // v5 is the output's value, so it is live past stage 2 and overlaps v3 in stage 2.
    let error = refuse(|plan| plan.slots.audio.of_value[5] = RunId::new(1));
    assert_eq!(error.check(), Check::Stored);
}

#[test]
fn an_output_value_stays_live_after_the_last_stage() {
    // The output reads v0, which is read last in stage 1; v3 is written in stage 2 into its run.
    // The app reads an output after the render, so v0 is live to the end and the share is refused.
    let error = refuse(|plan| plan.program.outputs = [(OUT, Input::Value(audio_value(0)))].into());
    assert!(matches!(
        error,
        VerifyError::SharedRun { first, second, .. } if first == audio(0) && second == audio(3)
    ));
}

#[test]
fn a_value_in_the_idle_run_is_refused() {
    let error = refuse(|plan| plan.slots.audio.of_value[0] = Arena::<Audio>::idle());
    assert_eq!(error, VerifyError::IdleRunAssigned { value: audio(0) });
    assert_eq!(error.check(), Check::Stored);
}

#[test]
fn an_event_value_in_the_idle_run_is_refused() {
    let error = refuse(|plan| {
        plan.slots.events.sizes[0] = Capacity::new(8).unwrap();
        plan.slots.events.of_value[0] = Arena::<Event>::idle();
    });
    assert!(
        matches!(error, VerifyError::IdleRunAssigned { value } if value.kind == ValueKind::Event)
    );
}

/// The stage interval of each audio value of the diamond, by hand: written in the stage of its
/// task, last read in the stage of its last reader, the output's value to one past the last stage.
const INTERVALS: [(usize, usize); 6] = [(0, 1), (1, 2), (1, 2), (2, 2), (2, 2), (2, 3)];

#[test]
fn every_single_reassignment_is_accepted_exactly_when_the_intervals_are_disjoint() {
    let (spec, plan) = diamond();
    let runs = plan.slots.audio.sizes.len() as u32;
    let overlap =
        |a: usize, b: usize| INTERVALS[a].0 <= INTERVALS[b].1 && INTERVALS[b].0 <= INTERVALS[a].1;
    let mut accepted = 0;
    for value in 0..6 {
        for run in 0..runs {
            let mut plan = plan.clone();
            plan.slots.audio.of_value[value] = RunId::new(run);
            let others = plan.slots.audio.of_value.clone();
            let safe = run != 0
                && (0..6).all(|other| {
                    other == value || others[other] != RunId::new(run) || !overlap(value, other)
                });
            let verdict = VerifiedPlan::verify(&spec, plan);
            assert_eq!(verdict.is_ok(), safe, "value {value} into run {run}");
            accepted += usize::from(safe);
        }
    }
    // Each value keeps its own run, and some move to a free or compatible run.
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
    assert_eq!(error.check(), Check::WellFormed);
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
    use tutti_graph_spec::{Process, Program, Slots, Spec, Values};
    use tutti_units::Latency;
    let sink = Declaration::new(Latency::ZERO)
        .audio_input(ChannelMap::MONO)
        .build()
        .unwrap();
    let mut spec = Spec::new(crate::fixture::config());
    spec.add(NodeKey::new(1), sink).unwrap();
    let process = || {
        Op::Process(Process {
            node: NodeIndex::new(0),
            arrival: Arrival::ZERO,
            audio_inputs: [Input::Idle].into(),
            audio_outputs: [].into(),
            event_inputs: [].into(),
            event_outputs: [].into(),
        })
    };
    let plan = |ops: Vec<Op>| Plan {
        program: Program {
            nodes: [NodeKey::new(1)].into(),
            tasks: [tutti_graph_spec::Task { ops: ops.into() }].into(),
            audio: Values::new([]),
            events: Values::new([]),
            audio_delays: [].into(),
            event_delays: [].into(),
            outputs: [].into(),
        },
        slots: Slots {
            audio: Arena::<Audio> {
                of_value: [].into(),
                sizes: [ChannelCount::MONO].into(),
            },
            events: Arena::<Event> {
                of_value: [].into(),
                sizes: [Capacity::new(0).unwrap()].into(),
            },
        },
        schedule: stages(&[&[0]]),
        alignment: Alignment::ZERO,
    };
    VerifiedPlan::verify(&spec, plan(vec![process()])).unwrap();
    let error = VerifiedPlan::verify(&spec, plan(vec![process(), process()])).unwrap_err();
    assert!(
        matches!(error, VerifyError::DuplicateProcess { first, second, .. }
        if first == at(0, 0) && second == at(0, 1))
    );
    let error = VerifiedPlan::verify(&spec, plan(vec![])).unwrap_err();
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
        plan.program.audio.sizes = [
            plan.program.audio.sizes.to_vec(),
            vec![ChannelCount::STEREO],
        ]
        .concat()
        .into();
        plan.slots.audio.of_value = [plan.slots.audio.of_value.to_vec(), vec![RunId::new(1)]]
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
fn a_run_of_the_wrong_size_is_refused() {
    let error = refuse(|plan| plan.slots.audio.sizes[1] = ChannelCount::MONO);
    assert!(matches!(
        error,
        VerifyError::RunSize { value, run: 1, expected: 2, found: 1 } if value == audio(0)
    ));
}

#[test]
fn a_run_that_does_not_exist_is_refused() {
    let error = refuse(|plan| plan.slots.audio.of_value[2] = RunId::new(40));
    assert_eq!(
        error,
        VerifyError::UnknownRun {
            value: audio(2),
            run: 40
        }
    );
}

#[test]
fn a_port_whose_value_is_not_of_the_declared_width_is_refused() {
    // a's output port is stereo; make its value and the value's run mono.
    let error = refuse(|plan| {
        plan.program.audio.sizes[1] = ChannelCount::MONO;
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
        plan.program.events.sizes[0] = Capacity::new(4).unwrap();
        plan.slots.events.sizes[1] = Capacity::new(4).unwrap();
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
fn an_idle_run_narrower_than_its_port_is_refused() {
    // src's audio input is unwired, so it reads the idle run.
    let error = refuse(|plan| plan.slots.audio.sizes[0] = ChannelCount::MONO);
    assert!(matches!(
        error,
        VerifyError::IdleRunTooNarrow {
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
        process.audio_inputs = [].into();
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
    let (mut spec, plan) = diamond();
    spec.remove(OUT).unwrap();
    spec.add_output(OUT, ChannelMap::MONO).unwrap();
    let error = VerifiedPlan::verify(&spec, plan).unwrap_err();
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
fn with_event_join(out: usize) -> (tutti_graph_spec::Spec, Plan) {
    let (spec, mut plan) = diamond();
    let e = tutti_graph_spec::ValueId::<Event>::new;
    plan.program.events.sizes = [Capacity::new(8).unwrap(), Capacity::new(out).unwrap()].into();
    plan.slots.events.sizes = [
        Capacity::new(0).unwrap(),
        Capacity::new(8).unwrap(),
        Capacity::new(out).unwrap(),
    ]
    .into();
    plan.slots.events.of_value = [RunId::new(1), RunId::new(2)].into();
    let mut ops = ops_of(&mut plan, 3);
    ops.insert(
        0,
        Op::JoinEvents(Join {
            sources: [e(0), e(0)].into(),
            out: e(1),
        }),
    );
    plan.program.tasks[3].ops = ops.into();
    (spec, plan)
}

#[test]
fn a_join_of_events_holds_the_sum_of_its_sources() {
    let (spec, plan) = with_event_join(16);
    VerifiedPlan::verify(&spec, plan).unwrap();
    let (spec, plan) = with_event_join(8);
    let error = VerifiedPlan::verify(&spec, plan).unwrap_err();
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
fn a_delay_keyed_by_a_wire_the_spec_lacks_is_refused() {
    let (spec, mut plan) = diamond();
    let Delay {
        key: AudioDelayKey::Wire(wire),
        len,
    } = plan.program.audio_delays[0]
    else {
        unreachable!()
    };
    let mut other = wire;
    other.to.key = NodeKey::new(99);
    plan.program.audio_delays[0] = Delay {
        key: AudioDelayKey::Wire(other),
        len,
    };
    let error = VerifiedPlan::verify(&spec, plan).unwrap_err();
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
fn the_schedule_must_list_every_task_once() {
    let error = refuse(|plan| plan.schedule = stages(&[&[0], &[1, 2]]));
    assert_eq!(
        error,
        VerifyError::TaskUnscheduled {
            task: TaskId::new(3)
        }
    );
    let error = refuse(|plan| plan.schedule = stages(&[&[0], &[1, 2], &[3, 1]]));
    assert_eq!(
        error,
        VerifyError::TaskRepeated {
            task: TaskId::new(1)
        }
    );
    let error = refuse(|plan| plan.schedule = stages(&[&[0], &[1, 2], &[3], &[4]]));
    assert_eq!(
        error,
        VerifyError::UnknownTask {
            task: TaskId::new(4)
        }
    );
}

#[test]
fn the_first_failing_check_is_the_error() {
    // A plan that breaks all three: the well-formed check names it.
    let error = refuse(|plan| {
        plan.schedule = stages(&[&[0], &[3], &[1, 2]]);
        plan.slots.audio.of_value[4] = RunId::new(1);
        plan.program.nodes = [SRC, A, B].into();
    });
    assert_eq!(error.check(), Check::WellFormed);
    let error = refuse(|plan| {
        plan.schedule = stages(&[&[0], &[3], &[1, 2]]);
        plan.slots.audio.of_value[4] = RunId::new(1);
    });
    assert_eq!(error.check(), Check::Ordered);
}

// Delays: one align for each delay line, and a bounded length.

/// The diamond with a second align, of the value `mix.out`, that names delay `delay` and writes a
/// new value in a run of its own.
fn with_second_align(delay: u32) -> (tutti_graph_spec::Spec, Plan) {
    let (spec, mut plan) = diamond();
    let v = audio_value;
    plan.program.audio = tutti_graph_spec::Values::<Audio>::new([ChannelCount::STEREO; 7]);
    plan.slots.audio.sizes = [ChannelCount::STEREO; 7].into();
    let mut runs = plan.slots.audio.of_value.to_vec();
    runs.push(RunId::new(6));
    plan.slots.audio.of_value = runs.into();
    let mut ops = ops_of(&mut plan, 3);
    ops.push(Op::AlignAudio(tutti_graph_spec::Align {
        source: v(5),
        out: v(6),
        delay: tutti_graph_spec::DelayId::new(delay),
    }));
    plan.program.tasks[3].ops = ops.into();
    (spec, plan)
}

#[test]
fn two_aligns_that_name_one_delay_are_refused() {
    let (spec, plan) = with_second_align(0);
    let error = VerifiedPlan::verify(&spec, plan).unwrap_err();
    assert_eq!(
        error,
        VerifyError::DelayShared {
            kind: ValueKind::Audio,
            delay: 0,
            first: at(3, 0),
            second: at(3, 3),
        }
    );
    assert_eq!(error.check(), Check::WellFormed);
}

#[test]
fn a_second_align_naming_a_missing_delay_is_the_unknown_delay_and_not_a_shared_one() {
    // Delay 1 does not exist, so the refusal is the unknown delay and not a shared one.
    let (spec, plan) = with_second_align(1);
    assert!(matches!(
        VerifiedPlan::verify(&spec, plan).unwrap_err(),
        VerifyError::UnknownDelay { delay: 1, .. }
    ));
}

#[test]
fn a_delay_of_exactly_the_longest_length_is_accepted_and_one_frame_more_is_refused() {
    let (spec, mut plan) = diamond();
    plan.program.audio_delays[0].len = MAX_DELAY;
    VerifiedPlan::verify(&spec, plan).unwrap();
    let error = refuse(|plan| {
        plan.program.audio_delays[0].len = Samples::new(MAX_DELAY.get() + 1);
    });
    assert_eq!(
        error,
        VerifyError::DelayTooLong {
            kind: ValueKind::Audio,
            delay: 0,
            len: MAX_DELAY.get() + 1,
        }
    );
    let error = refuse(|plan| plan.program.audio_delays[0].len = Samples::new(usize::MAX));
    assert!(matches!(
        error,
        VerifyError::DelayTooLong {
            len: usize::MAX,
            ..
        }
    ));
}

// Capacity: a join's sum is a capacity.

/// The diamond with an event join of `sources` copies of `e0` that writes a value of capacity `out`.
fn with_wide_event_join(sources: usize, out: usize) -> (tutti_graph_spec::Spec, Plan) {
    let (spec, mut plan) = diamond();
    let e = tutti_graph_spec::ValueId::<Event>::new;
    plan.program.events.sizes = [Capacity::new(8).unwrap(), Capacity::new(out).unwrap()].into();
    plan.slots.events.sizes = [
        Capacity::new(0).unwrap(),
        Capacity::new(8).unwrap(),
        Capacity::new(out).unwrap(),
    ]
    .into();
    plan.slots.events.of_value = [RunId::new(1), RunId::new(2)].into();
    let mut ops = ops_of(&mut plan, 3);
    ops.insert(
        0,
        Op::JoinEvents(Join {
            sources: vec![e(0); sources].into(),
            out: e(1),
        }),
    );
    plan.program.tasks[3].ops = ops.into();
    (spec, plan)
}

#[test]
fn a_join_of_events_that_sums_to_exactly_the_ceiling_is_accepted() {
    // 524 288 sources of capacity 8 sum to 4 194 304, which is Capacity::MAX.
    let (spec, plan) = with_wide_event_join(524_288, Capacity::MAX.get());
    VerifiedPlan::verify(&spec, plan).unwrap();
}

#[test]
fn a_join_of_events_that_sums_past_the_ceiling_is_refused_without_a_panic() {
    let (spec, plan) = with_wide_event_join(524_289, Capacity::MAX.get());
    let error = VerifiedPlan::verify(&spec, plan).unwrap_err();
    assert_eq!(
        error,
        VerifyError::JoinCapacity {
            at: at(3, 0),
            sum: 4_194_312,
        }
    );
    assert_eq!(error.check(), Check::WellFormed);
}

#[test]
fn capacity_keeps_its_range() {
    check_range_contract(&RangeContract {
        new: Capacity::new,
        get: Capacity::get,
        valid: &[0, 1, 4_194_304],
        invalid: &[4_194_305, usize::MAX],
    });
}
