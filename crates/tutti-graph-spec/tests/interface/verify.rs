//! The verifier over plans built by hand: one accepted draft and one seeded break for each check, V1 to V5.

use crate::fixture::{
    A, B, M, O1, O2, O3, O4, OUT, S, any_audio, any_event, audio_value, diamond, diamond_graph,
    edit_stages, event_value, layered_task_graph, long_wait_draft, outputs, refuse, stages_of,
};
use tutti_buffers::ChannelCount;
use tutti_graph_node::{FixedRate, PortKind, Rate};
use tutti_graph_spec::{
    AnyLineSource, AudioLineSource, Delay, Draft, EventSignal, GraphOutput, Input, NodeKey,
    Operation, OperationId, Plan, Port, Priority, Reading, Signal, Sum, Task, TaskGraph, TaskId,
    Topology, ValueId, ValueLayout, VerifyError,
};
use tutti_units::Samples;

/// The id of the operation at `(stage, task, index)` of the stages of `draft`: the tasks are numbered stage by
/// stage, as a layered task graph lists them.
fn operation_id_in_stage(draft: &Draft, stage: u32, task: u32, index: usize) -> OperationId {
    let layers = stages_of(draft);
    let first: usize = layers[..stage as usize].iter().map(Vec::len).sum();
    let wanted = TaskId::new((first + task as usize) as u32);
    draft
        .tasks
        .operations()
        .map(|(id, _)| id)
        .find(|id| id.task == wanted && id.index() as usize == index)
        .expect("an operation at that place")
}

/// The id of the operation at `index` of task `task`.
fn operation_id(draft: &Draft, task: u32, index: usize) -> OperationId {
    draft
        .tasks
        .operations()
        .map(|(id, _)| id)
        .find(|id| id.task == TaskId::new(task) && id.index() as usize == index)
        .expect("an operation at that place")
}

/// Gives audio value `value` a place of its own at the end of the arena, so that no other value overlaps it.
fn isolate(draft: &mut Draft, value: usize) {
    let size = draft.program.audio.iter().nth(value).unwrap();
    draft.storage.audio.offsets[value] = draft.storage.audio.len;
    draft.storage.audio.len += u32::try_from(size.count()).unwrap();
}

/// Adds a stereo audio value `a6` in a place of its own.
fn add_audio_value(draft: &mut Draft) {
    let mut sizes: Vec<_> = draft.program.audio.iter().collect();
    sizes.push(ChannelCount::STEREO);
    draft.program.audio = tutti_graph_spec::ValueSizes::new(sizes);
    let mut offsets = draft.storage.audio.offsets.to_vec();
    offsets.push(0);
    draft.storage.audio.offsets = offsets.into();
    isolate(draft, draft.storage.audio.offsets.len() - 1);
}

fn diamond_operation_id(stage: u32, task: u32, index: usize) -> OperationId {
    operation_id_in_stage(&diamond().1, stage, task, index)
}

fn audio_line_a() -> AudioLineSource {
    let (_, ports) = diamond_graph();
    AudioLineSource::Source(Port::new(A, ports.a_out).to_end())
}

fn event_line_s() -> Port<tutti_graph_node::EventSource> {
    let (_, ports) = diamond_graph();
    Port::new(S, ports.s_events).to_end()
}

// Accepted.

#[test]
fn a_correct_plan_is_accepted() {
    let (topology, draft) = diamond();
    let plan = Plan::verify(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        draft.clone(),
    )
    .unwrap();
    assert_eq!(plan.draft(), &draft);
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
}

#[test]
fn a_correct_plan_in_another_order_within_a_stage_is_accepted() {
    let (topology, mut draft) = diamond();
    edit_stages(&mut draft, |stages| stages[1].reverse());
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
}

#[test]
fn the_outputs_of_every_kind_are_accepted() {
    let (topology, draft, _) = outputs();
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
}

#[test]
fn an_empty_graph_has_the_empty_plan() {
    let draft = Draft::new(
        tutti_graph_spec::Program::new(
            tutti_graph_spec::ValueSizes::new([]),
            tutti_graph_spec::ValueSizes::new([]),
            [],
        ),
        TaskGraph::default(),
        tutti_graph_spec::Storage::new(ValueLayout::new(0, []), ValueLayout::new(0, [])),
    );
    Plan::verify(&Topology::new(), &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
}

// V2, order: a read after its write.

#[test]
fn a_read_in_an_earlier_stage_than_its_write_is_refused() {
    // The task of M moves ahead of the stage of A and B, whose values it reads.
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            let last = stages.pop().unwrap();
            stages.insert(1, last);
        });
    });
    assert!(
        matches!(error, VerifyError::ReadBeforeWrite { .. }),
        "{error}"
    );
}

#[test]
fn a_read_in_the_same_stage_as_its_write_is_refused() {
    // The tasks of A and B join the stage of S, whose value a0 they read.
    let (topology, mut draft) = diamond();
    edit_stages(&mut draft, |stages| {
        let second = stages.remove(1);
        stages[0].extend(second);
    });
    let error = Plan::verify(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        draft.clone(),
    )
    .unwrap_err();
    assert_eq!(
        error,
        VerifyError::ReadBeforeWrite {
            value: any_audio(0),
            writer: operation_id_in_stage(&draft, 0, 0, 0),
            reader: operation_id_in_stage(&draft, 0, 1, 0),
        }
    );
}

#[test]
fn a_read_before_its_write_in_one_task_is_refused() {
    // The `NodeCall` of M runs before the sum that writes the value it reads.
    let (topology, mut draft) = diamond();
    edit_stages(&mut draft, |stages| stages[2][0].1.reverse());
    let error = Plan::verify(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        draft.clone(),
    )
    .unwrap_err();
    assert!(
        matches!(
            error,
            VerifyError::ReadBeforeWrite {
                value, ..
            } if value == any_audio(3)
        ),
        "{error}"
    );
}

#[test]
fn an_operation_that_reads_its_own_output_is_refused() {
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            let Operation::SumAudio(sum) = &mut stages[2][0].1[2] else {
                panic!("the sum")
            };
            sum.inputs = [audio_value(4), audio_value(2)].into();
        });
    });
    let operation = diamond_operation_id(2, 0, 2);
    assert_eq!(
        error,
        VerifyError::ReadBeforeWrite {
            value: any_audio(4),
            writer: operation,
            reader: operation,
        }
    );
}

#[test]
fn a_delay_before_the_node_call_that_feeds_its_line_is_refused() {
    // The delay on the line of A moves into the task of S, in the stage before A's `NodeCall`.
    let (topology, mut draft) = diamond();
    edit_stages(&mut draft, |stages| {
        let delay = stages[2][0].1.remove(0);
        stages[0][0].1.push(delay);
    });
    let error = Plan::verify(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        draft.clone(),
    )
    .unwrap_err();
    assert_eq!(
        error,
        VerifyError::DelayBeforeFeeder {
            line: AnyLineSource::Audio(audio_line_a()),
            delay: operation_id_in_stage(&draft, 0, 0, 1),
            feeder: operation_id_in_stage(&draft, 1, 0, 0),
        }
    );
}

#[test]
fn a_delay_after_its_feeder_in_the_feeders_own_task_is_accepted() {
    // A delay in the stage of the feeder but later in the same task is after it; in another task of
    // that stage it is not. Here the line of S's events is read by a delay inside the task of S after its `NodeCall`.
    let (topology, mut draft) = diamond();
    edit_stages(&mut draft, |stages| {
        let delay = stages[2][0].1.remove(1);
        stages[0][0].1.push(delay);
    });
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
}

#[test]
fn a_delay_beside_its_feeder_in_another_task_of_the_stage_is_refused() {
    let (topology, mut draft) = diamond();
    edit_stages(&mut draft, |stages| {
        let delay = stages[2][0].1.remove(1);
        stages[0].push((NodeKey::new(99), vec![delay]));
    });
    // The new task has an unknown source: the well-formedness check refuses it first.
    assert!(matches!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::UnknownTaskHead { .. }
    ));
}

#[test]
fn the_priority_is_a_hint_and_any_ranks_are_accepted() {
    let (topology, mut draft) = diamond();
    let ranks = [7, 7, 0, u32::MAX];
    draft.tasks = crate::fixture::rebuild(&draft.tasks, |id, task, _| {
        (task, Priority::new(ranks[id.index()]))
    });
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
}

// V2, order, over a task graph that is not layered.

/// The diamond's four tasks in the order S, A, B, M with the edges `edges`.
fn diamond_with_edges(edges: &[(u32, u32)]) -> (Topology, Draft) {
    let (topology, mut draft) = diamond();
    let tasks: Vec<Task> = draft
        .tasks
        .tasks()
        .map(|(_, task)| Task::new(task.head, task.operations.to_vec()))
        .collect();
    draft.tasks = crate::fixture::task_graph(tasks, edges);
    (topology, draft)
}

#[test]
fn a_data_edge_between_tasks_that_no_path_orders_is_refused() {
    // Without S before B, B reads a0 with nothing that puts it after S's task.
    let (topology, draft) = diamond_with_edges(&[(0, 1), (1, 3), (2, 3)]);
    let error = Plan::verify(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        draft.clone(),
    )
    .unwrap_err();
    assert_eq!(
        error,
        VerifyError::ReadBeforeWrite {
            value: any_audio(0),
            writer: operation_id(&draft, 0, 0),
            reader: operation_id(&draft, 2, 0),
        }
    );
}

#[test]
fn a_path_through_other_tasks_orders_a_data_edge() {
    // S leads to M only by way of A and by way of B: the reads of M need no edge of their own.
    let (topology, draft) = diamond_with_edges(&[(0, 1), (0, 2), (1, 3), (2, 3)]);
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
    // A chain through all four: every pair is ordered by reachability, and the verifier accepts the tasks in a line.
    let (topology, draft) = diamond_with_edges(&[(0, 1), (1, 2), (2, 3)]);
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
}

#[test]
fn edges_that_a_transitive_reduction_would_drop_are_accepted() {
    // 0 to 3 is implied by the paths through A and B; it is not a rule of a plan that it be left out.
    let (topology, draft) = diamond_with_edges(&[(0, 1), (0, 2), (1, 3), (2, 3), (0, 3)]);
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
    // The same edge twice is two entries of `required`, which the table counts.
    let (topology, draft) = diamond_with_edges(&[(0, 1), (0, 2), (1, 3), (2, 3), (1, 3)]);
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
}

#[test]
fn an_edge_that_goes_the_wrong_way_does_not_order_a_read() {
    // The tasks run M, then A and B, then S: every read comes before its write.
    let (topology, mut draft) = diamond();
    let mut reversed: Vec<Task> = draft
        .tasks
        .tasks()
        .map(|(_, task)| Task::new(task.head, task.operations.to_vec()))
        .collect();
    reversed.reverse();
    draft.tasks = crate::fixture::task_graph(reversed, &[(0, 1), (0, 2), (1, 3), (2, 3)]);
    assert!(matches!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::ReadBeforeWrite { .. }
    ));
}

#[test]
fn a_delay_in_a_task_that_the_feeders_task_does_not_lead_to_is_refused() {
    // The delay on the line of A moves into the task of B, which A's task does not lead to.
    let (topology, mut draft) = diamond();
    edit_stages(&mut draft, |stages| {
        let delay = stages[2][0].1.remove(0);
        stages[1][1].1.push(delay);
    });
    let error = Plan::verify(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        draft.clone(),
    )
    .unwrap_err();
    assert_eq!(
        error,
        VerifyError::DelayBeforeFeeder {
            line: AnyLineSource::Audio(audio_line_a()),
            delay: operation_id(&draft, 2, 1),
            feeder: operation_id(&draft, 1, 0),
        }
    );
    // In a task that A leads to by a path of two edges, the delay is after its feeder.
    let (topology, mut draft) = diamond_with_edges(&[(0, 1), (0, 2), (1, 2), (1, 3), (2, 3)]);
    let mut tasks: Vec<Task> = draft
        .tasks
        .tasks()
        .map(|(_, task)| Task::new(task.head, task.operations.to_vec()))
        .collect();
    let mut m = tasks[3].operations.to_vec();
    let delay = m.remove(0);
    tasks[3] = Task::new(M, m);
    let mut b = tasks[2].operations.to_vec();
    b.push(delay);
    tasks[2] = Task::new(B, b);
    draft.tasks = crate::fixture::task_graph(tasks, &[(0, 1), (0, 2), (1, 2), (1, 3), (2, 3)]);
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
}

// V3, storage.

/// The diamond's six audio values by hand, for an oracle that shares no code with the verifier: the place of
/// the writer and the places of the readers, each as (stage, task in the stage, position in the task), and
/// whether an output reads the value after the render. `a1` is read by nobody: it only feeds a line.
struct Use {
    writer: (u32, u32, usize),
    readers: &'static [(u32, u32, usize)],
    output: bool,
}

const USES: [Use; 6] = [
    Use {
        writer: (0, 0, 0),
        readers: &[(1, 0, 0), (1, 1, 0)],
        output: false,
    },
    Use {
        writer: (1, 0, 0),
        readers: &[],
        output: false,
    },
    Use {
        writer: (1, 1, 0),
        readers: &[(2, 0, 2)],
        output: false,
    },
    Use {
        writer: (2, 0, 0),
        readers: &[(2, 0, 2)],
        output: false,
    },
    Use {
        writer: (2, 0, 2),
        readers: &[(2, 0, 3)],
        output: false,
    },
    Use {
        writer: (2, 0, 3),
        readers: &[],
        output: true,
    },
];

/// Whether the place `a` is before the place `b`: in an earlier stage, or earlier in one task.
fn is_placed_before(a: (u32, u32, usize), b: (u32, u32, usize)) -> bool {
    a.0 < b.0 || (a.0 == b.0 && a.1 == b.1 && a.2 < b.2)
}

/// Whether `x` is freed before `y` is written, by the definition: `x` is not read after the render, and its writer and its readers are before the
/// writer of `y`.
fn is_freed_before(x: usize, y: usize) -> bool {
    !USES[x].output
        && is_placed_before(USES[x].writer, USES[y].writer)
        && USES[x]
            .readers
            .iter()
            .all(|&r| is_placed_before(r, USES[y].writer))
}

#[test]
fn two_values_that_are_live_together_in_one_place_are_refused() {
    // a3 joins a2 at plane 4: a3 is written in the task of M, whose sum reads a2 and a3 together.
    let error = refuse(|draft| draft.storage.audio.offsets[3] = 4);
    assert_eq!(
        error,
        VerifyError::UnorderedOverlap {
            first: any_audio(2),
            second: any_audio(3),
        }
    );
}

#[test]
fn a_value_is_in_use_until_its_last_read() {
    // a0 is written by S and read by A and B; a2 is written by B, in parallel with the read by A.
    let error = refuse(|draft| draft.storage.audio.offsets[2] = 0);
    assert!(
        matches!(
            error,
            VerifyError::UnorderedOverlap { first, second }
            if first == any_audio(0) && second == any_audio(2)
        ),
        "{error}"
    );
}

#[test]
fn an_operation_never_writes_over_a_value_it_reads() {
    // a4 is read by M's `NodeCall`, which writes a5.
    let error = refuse(|draft| draft.storage.audio.offsets[5] = 2);
    assert!(
        matches!(
            error,
            VerifyError::UnorderedOverlap { first, second }
            if first == any_audio(4) && second == any_audio(5)
        ),
        "{error}"
    );
}

#[test]
fn an_output_value_is_read_after_the_last_task_so_nothing_is_written_over_it() {
    // A delay in a task after M writes a6. At the place of a5, the output value of M, it is refused; at the place
    // of a4, which is free once M has run, it passes the order check (and the draft is refused later for the delay nobody needs).
    let refuse_late_delay = |offset: u32| {
        let (topology, mut draft) = diamond();
        add_audio_value(&mut draft);
        draft.storage.audio.offsets[6] = offset;
        edit_stages(&mut draft, |stages| {
            stages.push(vec![(
                OUT,
                vec![Operation::DelayAudio(Delay {
                    line: audio_line_a(),
                    length: Samples::new(100),
                    generations: (),
                    output: audio_value(6),
                })],
            )]);
        });
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err()
    };
    assert_eq!(
        refuse_late_delay(6),
        VerifyError::UnorderedOverlap {
            first: any_audio(5),
            second: any_audio(6),
        }
    );
    assert!(!matches!(
        refuse_late_delay(2),
        VerifyError::UnorderedOverlap { .. }
    ));
}

#[test]
fn an_output_value_may_take_the_place_of_values_freed_before_it_is_written() {
    // a5 at 0, over a0 (read by A and B) and a3 (read by the sum that precedes M's `NodeCall`).
    let (topology, mut draft) = diamond();
    draft.storage.audio.offsets[5] = 0;
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
}

#[test]
fn every_single_move_is_accepted_exactly_when_the_values_it_meets_are_ordered() {
    let (topology, draft) = diamond();
    let mut accepted = 0;
    for value in 0..6 {
        for place in 0..4u32 {
            let mut moved = draft.clone();
            moved.storage.audio.offsets[value] = place * 2;
            let others = moved.storage.audio.offsets.clone();
            let safe = (0..6).all(|other| {
                other == value
                    || others[other] != place * 2
                    || is_freed_before(value, other)
                    || is_freed_before(other, value)
            });
            assert_eq!(
                Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), moved).is_ok(),
                safe,
                "value {value} to place {place}"
            );
            accepted += usize::from(safe);
        }
    }
    assert!(accepted >= 6);
}

#[test]
fn values_may_share_memory_exactly_when_the_edges_of_the_task_graph_order_them() {
    // A and B run in parallel in the diamond, so the value of A and the value of B may not share memory.
    let (topology, mut draft) = diamond();
    draft.storage.audio.offsets[2] = draft.storage.audio.offsets[1];
    assert_eq!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::UnorderedOverlap {
            first: any_audio(1),
            second: any_audio(2),
        }
    );
    // With the edge A to B added, A's value is free before B writes: they may share, though S, A, B and M
    // are one chain whose tasks are ordered only by reachability.
    let (topology, mut draft) = diamond_with_edges(&[(0, 1), (1, 2), (2, 3)]);
    draft.storage.audio.offsets[2] = draft.storage.audio.offsets[1];
    draft.storage.audio.offsets[4] = 8;
    draft.storage.audio.len = 10;
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
}

#[test]
fn overlapping_ranges_that_start_at_different_offsets_are_checked() {
    // a3 starts half a value into a2 and still meets it.
    let error = refuse(|draft| {
        draft.storage.audio.offsets[3] = 4 - 1;
        draft.storage.audio.len = 8;
    });
    assert!(
        matches!(error, VerifyError::UnorderedOverlap { .. }),
        "{error}"
    );
    // Touching ranges do not overlap: a3 right after a2.
    let (topology, mut draft) = diamond();
    draft.storage.audio.offsets[3] = 6;
    draft.storage.audio.offsets[5] = 8;
    draft.storage.audio.len = 10;
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
}

#[test]
fn a_value_that_reaches_past_its_arena_is_refused() {
    let error = refuse(|draft| draft.storage.audio.offsets[5] = 7);
    assert_eq!(
        error,
        VerifyError::ValueOutsideArena {
            value: any_audio(5),
            offset: 7,
            length: 2,
            arena_len: 8,
        }
    );
    // The last value to end exactly at the end of the arena is inside it.
    let (topology, mut draft) = diamond();
    draft.storage.audio.len = 7;
    assert!(matches!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::ValueOutsideArena { value, .. } if value == any_audio(5)
    ));
    let error = refuse(|draft| draft.storage.audio.offsets[0] = u32::MAX);
    assert!(
        matches!(error, VerifyError::ValueOutsideArena { value, .. } if value == any_audio(0)),
        "an offset that overflows is outside: {error}"
    );
}

#[test]
fn an_event_value_is_as_long_as_its_rate() {
    let error = refuse(|draft| draft.storage.events.offsets[1] = 17);
    assert_eq!(
        error,
        VerifyError::ValueOutsideArena {
            value: any_event(1),
            offset: 17,
            length: 16,
            arena_len: 32,
        }
    );
}

#[test]
fn the_event_values_are_checked_for_overlap_too() {
    // The two sources are in tasks no edge orders: their values may not share slots, whatever their capacities.
    let (topology, draft) = event_sum_draft(12);
    Plan::verify(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        draft.clone(),
    )
    .unwrap();
    let mut shared = draft;
    shared.storage.events.offsets[1] = 0;
    assert_eq!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), shared).unwrap_err(),
        VerifyError::UnorderedOverlap {
            first: any_event(0),
            second: any_event(1),
        }
    );
    // The sum's value over the slots of the first value it reads: an operation never writes over what it reads.
    let (topology, mut draft) = event_sum_draft(12);
    draft.storage.events.offsets[2] = 0;
    assert!(matches!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::UnorderedOverlap { .. }
    ));
}

/// The silence buffer is as wide as the widest port that reads it and the widest value, derived once with the plan: nothing in the
/// draft says it.
#[test]
fn the_silence_width_is_the_widest_port_or_value_of_the_graph() {
    // The outputs fixture is mono, an output reads silence of width 1, and its values are mono.
    let (topology, draft, _) = outputs();
    assert_eq!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft)
            .unwrap()
            .silence_width(),
        ChannelCount::MONO
    );
    // The diamond is stereo.
    let (topology, draft) = diamond();
    assert_eq!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft)
            .unwrap()
            .silence_width(),
        ChannelCount::STEREO
    );
}

// V1, form: ids, writers and processes.

#[test]
fn a_node_with_no_node_call_is_refused() {
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            stages[2][0].1.pop();
        })
    });
    assert_eq!(error, VerifyError::MissingNodeCall { node: M });
}

#[test]
fn a_second_node_call_of_a_node_is_refused() {
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            let again = stages[1][1].1[0].clone();
            stages[1][1].1.push(again);
        });
    });
    let first = diamond_operation_id(1, 1, 0);
    assert!(
        matches!(error, VerifyError::DuplicateNodeCall { node, first: f, .. } if node == B && f == first),
        "{error}"
    );
}

#[test]
fn a_value_nobody_writes_is_refused() {
    // The delay that writes a3 is gone.
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            stages[2][0].1.remove(0);
        })
    });
    assert_eq!(
        error,
        VerifyError::MissingWriter {
            value: any_audio(3)
        }
    );
}

#[test]
fn a_value_with_two_writers_is_refused() {
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            let Operation::SumAudio(sum) = &mut stages[2][0].1[2] else {
                panic!("the sum")
            };
            sum.output = audio_value(3);
        });
    });
    assert!(
        matches!(
            error,
            VerifyError::DuplicateWriter {
                value, ..
            } if value == any_audio(3)
        ),
        "{error}"
    );
}

#[test]
fn an_id_out_of_range_is_refused() {
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            let Operation::SumAudio(sum) = &mut stages[2][0].1[2] else {
                panic!("the sum")
            };
            sum.inputs = [audio_value(3), audio_value(9)].into();
        });
    });
    assert_eq!(
        error,
        VerifyError::UnknownValue {
            operation_id: diamond_operation_id(2, 0, 2),
            value: any_audio(9)
        }
    );
}

#[test]
fn the_arena_must_place_every_value() {
    let error = refuse(|draft| {
        let mut offsets = draft.storage.audio.offsets.to_vec();
        offsets.pop();
        draft.storage.audio.offsets = offsets.into();
    });
    assert_eq!(
        error,
        VerifyError::ValueOffsetCount {
            signal: Signal::Audio,
            offsets: 5,
            values: 6
        }
    );
}

#[test]
fn a_port_whose_value_is_not_of_the_declared_width_is_refused() {
    let error = refuse(|draft| {
        let mut sizes: Vec<_> = draft.program.audio.iter().collect();
        sizes[1] = ChannelCount::MONO;
        draft.program.audio = tutti_graph_spec::ValueSizes::new(sizes);
    });
    assert!(
        matches!(
            error,
            VerifyError::NodeCallPortSize {
                port_kind: PortKind::AudioOutput,
                expected: 2,
                found: 1,
                ..
            }
        ),
        "{error}"
    );
}

#[test]
fn an_event_output_of_the_wrong_rate_is_refused() {
    let error = refuse(|draft| {
        let mut sizes: Vec<_> = draft.program.events.iter().collect();
        sizes[0] = Rate::new(8);
        draft.program.events = tutti_graph_spec::ValueSizes::new(sizes);
    });
    assert!(
        matches!(
            error,
            VerifyError::NodeCallPortSize {
                port_kind: PortKind::EventOutput,
                expected: 16,
                found: 8,
                ..
            }
        ),
        "{error}"
    );
}

#[test]
fn silence_of_the_wrong_width_is_refused() {
    // A input port with no wire reads silence as wide as the port: here A's input is wired, so the
    // silence is wrong in width and in kind.
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            let Operation::Call(call) = &mut stages[1][0].1[0] else {
                panic!("A")
            };
            call.audio.inputs = [Input::Silence(ChannelCount::MONO)].into();
        });
    });
    assert!(
        matches!(
            error,
            VerifyError::NodeCallPortSize {
                port_kind: PortKind::AudioInput,
                expected: 2,
                found: 1,
                ..
            }
        ),
        "{error}"
    );
}

#[test]
fn a_node_call_with_the_wrong_number_of_ports_is_refused() {
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            let Operation::Call(call) = &mut stages[1][0].1[0] else {
                panic!("A")
            };
            call.audio.inputs = [].into();
        });
    });
    assert!(
        matches!(
            error,
            VerifyError::NodeCallPortCount {
                port_kind: PortKind::AudioInput,
                expected: 1,
                found: 0,
                ..
            }
        ),
        "{error}"
    );
}

#[test]
fn a_node_call_for_an_output_or_an_absent_key_is_refused() {
    for node in [OUT, NodeKey::new(99)] {
        let error = refuse(|draft| {
            edit_stages(draft, |stages| {
                let Operation::Call(call) = &mut stages[1][0].1[0] else {
                    panic!("A")
                };
                call.node = node;
            });
        });
        assert!(
            matches!(error, VerifyError::UnknownNode { node: n, .. } if n == node),
            "{error}"
        );
    }
}

#[test]
fn the_outputs_must_be_the_graphs_outputs() {
    let error = refuse(|draft| {
        draft.program.outputs = [GraphOutput {
            node: NodeKey::new(9),
            value: Input::Value(audio_value(5)),
        }]
        .into();
    });
    assert_eq!(error, VerifyError::OutputKeyMismatch);
}

#[test]
fn an_output_of_the_wrong_width_is_refused() {
    let error = refuse(|draft| {
        draft.program.outputs = [GraphOutput {
            node: OUT,
            value: Input::Silence(ChannelCount::MONO),
        }]
        .into();
    });
    assert_eq!(
        error,
        VerifyError::OutputWidth {
            output: OUT,
            expected: ChannelCount::STEREO,
            found: ChannelCount::MONO,
        }
    );
}

#[test]
fn an_output_that_reads_a_missing_value_is_refused() {
    let error = refuse(|draft| {
        draft.program.outputs = [GraphOutput {
            node: OUT,
            value: Input::Value(audio_value(9)),
        }]
        .into();
    });
    assert_eq!(
        error,
        VerifyError::UnknownOutputValue {
            output: OUT,
            value: ValueId::new(9),
        }
    );
}

#[test]
fn a_task_head_must_be_a_vertex_of_the_graph_and_have_one_task() {
    let error = refuse(|draft| edit_stages(draft, |stages| stages[1][0].0 = NodeKey::new(99)));
    assert!(
        matches!(error, VerifyError::UnknownTaskHead { node, .. } if node == NodeKey::new(99)),
        "{error}"
    );
    let error = refuse(|draft| edit_stages(draft, |stages| stages[1][1].0 = A));
    assert!(
        matches!(error, VerifyError::DuplicateTaskHead { node, .. } if node == A),
        "{error}"
    );
}

// The well-formedness check: sums, delays and lines.

/// The fixture of a sum of events: two sources of capacity 8 and 4, an event sum of 12.
fn event_sum_graph() -> (Topology, tutti_graph_node::EventInput) {
    let source = |capacity: u32| {
        let mut declaration = tutti_graph_node::Declaration::new();
        declaration.event_output(FixedRate::new(capacity).unwrap());
        declaration
    };
    let mut declaration = tutti_graph_node::Declaration::new();
    let input = declaration.event_input();
    let mut topology = Topology::new();
    topology.add_node(NodeKey::new(1), source(8)).unwrap();
    topology.add_node(NodeKey::new(2), source(4)).unwrap();
    topology.add_node(NodeKey::new(3), declaration).unwrap();
    for key in [1, 2] {
        let [out] = topology
            .declaration(NodeKey::new(key))
            .unwrap()
            .event_outputs()
            .indices()
            .unwrap();
        topology
            .connect(tutti_graph_spec::Wire::event(
                Port::new(NodeKey::new(key), out),
                Port::new(NodeKey::new(3), input),
            ))
            .unwrap();
    }
    (topology, input)
}

/// The draft of [`event_sum_graph`], with the sum's output of `sum_capacity` events.
fn event_sum_draft(sum_capacity: u64) -> (Topology, Draft) {
    let (topology, _) = event_sum_graph();
    let call = |node: u64, outputs: Vec<u32>, inputs: Vec<Input<EventSignal>>| {
        Operation::Call(tutti_graph_spec::NodeCall::new(
            NodeKey::new(node),
            tutti_graph_spec::PortValues::new([], [], []),
            tutti_graph_spec::PortValues::new(inputs, outputs.into_iter().map(event_value), []),
        ))
    };
    let tasks = layered_task_graph(vec![
        vec![
            Task::new(NodeKey::new(1), [call(1, vec![0], vec![])]),
            Task::new(NodeKey::new(2), [call(2, vec![1], vec![])]),
        ],
        vec![Task::new(
            NodeKey::new(3),
            [
                Operation::SumEvents(Sum {
                    port: Port::new(NodeKey::new(3), event_sum_graph().1).to_end(),
                    inputs: [event_value(0), event_value(1)].into(),
                    output: event_value(2),
                }),
                call(3, vec![], vec![Input::Value(event_value(2))]),
            ],
        )],
    ]);
    let program = tutti_graph_spec::Program::new(
        tutti_graph_spec::ValueSizes::new([]),
        tutti_graph_spec::ValueSizes::new([8, 4, sum_capacity].map(Rate::new)),
        [],
    );
    // The values lie side by side: the sum writes its value while it reads the other two.
    let storage = tutti_graph_spec::Storage::new(
        ValueLayout::new(0, []),
        ValueLayout::new(12 + u32::try_from(sum_capacity).unwrap(), [0, 8, 12]),
    );
    (topology, Draft::new(program, tasks, storage))
}

#[test]
fn a_sum_of_events_holds_the_sum_of_its_inputs() {
    let (topology, draft) = event_sum_draft(12);
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
    let (topology, draft) = event_sum_draft(8);
    let operation = operation_id_in_stage(&draft, 1, 0, 0);
    assert_eq!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::OperationSize {
            operation_id: operation,
            signal: Signal::Event,
            expected: 12,
            found: 8
        }
    );
}

#[test]
fn a_sum_of_audio_values_of_one_width_is_the_rule_for_audio() {
    let error = refuse(|draft| {
        let mut sizes: Vec<_> = draft.program.audio.iter().collect();
        sizes[2] = ChannelCount::MONO;
        draft.program.audio = tutti_graph_spec::ValueSizes::new(sizes);
    });
    assert!(
        matches!(error, VerifyError::NodeCallPortSize { .. }),
        "{error}"
    );
}

#[test]
fn a_delay_on_a_line_the_graph_does_not_need_is_refused() {
    // S's audio output has no wire that waits, so the graph has no line at it.
    let (_, ports) = diamond_graph();
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            let Operation::DelayAudio(delay) = &mut stages[2][0].1[0] else {
                panic!("the delay")
            };
            delay.line = AudioLineSource::Source(Port::new(S, ports.s_audio).to_end());
        });
    });
    assert_eq!(
        error,
        VerifyError::UnknownLine {
            operation_id: diamond_operation_id(2, 0, 0),
            line: AnyLineSource::Audio(AudioLineSource::Source(
                Port::new(S, ports.s_audio).to_end()
            ))
        }
    );
}

#[test]
fn a_delay_longer_than_its_line_is_refused() {
    // The line of A's output is as long as its longest needed delay, 192 frames.
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            let Operation::DelayAudio(delay) = &mut stages[2][0].1[0] else {
                panic!("the delay")
            };
            delay.length = Samples::new(200);
        });
    });
    assert_eq!(
        error,
        VerifyError::DelayPastLine {
            operation_id: diamond_operation_id(2, 0, 0),
            line: AnyLineSource::Audio(audio_line_a()),
            length: Samples::new(200),
            line_length: Samples::new(192),
        }
    );
}

#[test]
fn two_delays_of_one_line_and_length_are_refused() {
    let (topology, mut draft) = diamond();
    edit_stages(&mut draft, |stages| {
        let second = Operation::DelayAudio(Delay {
            line: audio_line_a(),
            length: Samples::new(192),
            generations: (),
            output: audio_value(6),
        });
        stages[2][0].1.insert(1, second);
    });
    add_audio_value(&mut draft);
    let error = Plan::verify(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        draft.clone(),
    )
    .unwrap_err();
    assert_eq!(
        error,
        VerifyError::DuplicateDelay {
            line: AnyLineSource::Audio(audio_line_a()),
            length: Samples::new(192),
            first: operation_id_in_stage(&draft, 2, 0, 0),
            second: operation_id_in_stage(&draft, 2, 0, 1),
        }
    );
}

// V4, timing.

/// The arrival of each node, the alignment and the delay lines are derived from the graph once, with the plan: the draft says
/// none of them.
#[test]
fn the_plan_derives_the_arrivals_the_alignment_and_the_lines_of_the_graph() {
    let (topology, draft) = diamond();
    let plan = Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
    assert_eq!(plan.alignment().get(), Samples::new(256));
    let arrivals: Vec<(u64, usize)> = [S, A, B, M, OUT]
        .into_iter()
        .map(|node| (node.get(), plan.arrival(node).unwrap().get().get()))
        .collect();
    assert_eq!(arrivals, [(1, 0), (2, 0), (3, 0), (4, 256), (5, 256)]);
    assert_eq!(plan.arrival(NodeKey::new(99)), None);
    // The wire from A waits 192 frames, as wide as A's output; the event wire from S waits 256, at the capacity of S.
    let audio: Vec<_> = plan
        .audio_lines()
        .iter()
        .map(|line| (line.source, line.length.get(), line.size.count()))
        .collect();
    assert_eq!(audio, [(audio_line_a(), 192, 2)]);
    let events: Vec<_> = plan
        .event_lines()
        .iter()
        .map(|line| (line.source, line.length.get(), line.size))
        .collect();
    assert_eq!(events, [(event_line_s(), 256, Rate::new(16))]);
}

#[test]
fn a_delay_of_the_wrong_length_leaves_the_needed_delay_missing() {
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            let Operation::DelayAudio(delay) = &mut stages[2][0].1[0] else {
                panic!("the delay")
            };
            delay.length = Samples::new(191);
        });
    });
    assert_eq!(
        error,
        VerifyError::MissingDelay {
            line: AnyLineSource::Audio(audio_line_a()),
            length: Samples::new(192)
        }
    );
}

#[test]
fn a_delay_on_a_wire_leaves_out_the_latency_of_its_source() {
    // w3 leaves A, whose latency is 64: its slack is 256 - 0 - 64 = 192 and not 256.
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            let Operation::DelayAudio(delay) = &mut stages[2][0].1[0] else {
                panic!("the delay")
            };
            delay.length = Samples::new(256);
        });
    });
    assert_eq!(
        error,
        VerifyError::DelayPastLine {
            operation_id: diamond_operation_id(2, 0, 0),
            line: AnyLineSource::Audio(audio_line_a()),
            length: Samples::new(256),
            line_length: Samples::new(192),
        }
    );
}

#[test]
fn a_delay_nobody_needs_is_refused() {
    let (topology, mut draft) = diamond();
    edit_stages(&mut draft, |stages| {
        stages[2][0].1.insert(
            0,
            Operation::DelayAudio(Delay {
                line: audio_line_a(),
                length: Samples::new(50),
                generations: (),
                output: audio_value(6),
            }),
        );
    });
    add_audio_value(&mut draft);
    let operation = operation_id_in_stage(&draft, 2, 0, 0);
    assert_eq!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::ExtraDelay {
            operation_id: operation,
            line: AnyLineSource::Audio(audio_line_a()),
            length: Samples::new(50)
        }
    );
}

#[test]
fn a_delay_after_the_sum_at_an_output_is_the_alignment_less_the_arrival_of_the_output() {
    // O1 arrives at 0 and the alignment is 200: its one delay is 200 frames, on the line of its sum.
    let (topology, mut draft, lines) = outputs();
    edit_stages(&mut draft, |stages| {
        let Operation::DelayAudio(delay) = &mut stages[1][1].1[1] else {
            panic!("the delay")
        };
        delay.length = Samples::new(199);
    });
    assert_eq!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::MissingDelay {
            line: AnyLineSource::Audio(lines.after_sum),
            length: Samples::new(200)
        }
    );
}

#[test]
fn an_output_with_one_wire_is_delayed_on_a_line_of_its_own() {
    // O3's one wire has no slack, and P's other wire has none either: the only line that P reaches
    // is O3's own, after a sum of P's value alone.
    let (topology, draft, lines) = outputs();
    let plan = Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
    let line = plan.audio_lines().get(lines.after_one).unwrap();
    assert_eq!(line.length, Samples::new(200));
    assert_eq!(line.size, ChannelCount::MONO);
    assert_eq!(plan.audio_lines().len(), 2);
}

#[test]
fn an_output_with_no_wire_has_no_site_and_reads_silence() {
    let (topology, draft, _) = outputs();
    let mut wrong = draft.clone();
    wrong.program.outputs = [
        GraphOutput {
            node: O1,
            value: Input::Value(audio_value(4)),
        },
        GraphOutput {
            node: O2,
            value: Input::Value(audio_value(2)),
        },
        GraphOutput {
            node: tutti_graph_spec::NodeKey::new(13),
            value: Input::Value(audio_value(6)),
        },
        GraphOutput {
            node: O4,
            value: Input::Value(audio_value(0)),
        },
    ]
    .into();
    assert_eq!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), wrong).unwrap_err(),
        VerifyError::WrongOutput {
            output: O4,
            expected: Reading::Silence(1),
            found: Reading::Value(any_audio(0)),
        }
    );
}

#[test]
fn a_delay_of_the_slack_of_ten_seconds_is_accepted_and_one_frame_more_is_past_its_line() {
    let budget = crate::fixture::LONG;
    let (topology, draft) = long_wait_draft(budget);
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
    let (topology, draft) = long_wait_draft(budget + 1);
    assert!(
        matches!(Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(), VerifyError::DelayPastLine { length, line_length, .. } if length == Samples::new(budget + 1) && line_length == Samples::new(budget))
    );
}

// V5, lowering: each read is what the wires say.

#[test]
fn an_input_that_reads_another_value_than_its_wire_gives_is_refused() {
    // M's event input reads e0 (the events of S, in stage 0) and not the delay e1 its wire needs.
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            let Operation::Call(call) = &mut stages[2][0].1[3] else {
                panic!("M")
            };
            call.events.inputs = [Input::Value(event_value(0))].into();
        });
    });
    assert_eq!(
        error,
        VerifyError::WrongInput {
            operation_id: diamond_operation_id(2, 0, 3),
            node: M,
            port_kind: PortKind::EventInput,
            position: 0,
            expected: Reading::Value(any_event(1)),
            found: Reading::Value(any_event(0)),
        }
    );
}

#[test]
fn a_wire_that_waits_reads_the_delay_and_not_the_value_of_its_source() {
    // The sum of M adds the value a1 of A itself and not the delay of 192 frames.
    let error = refuse(|draft| {
        isolate(draft, 1);
        edit_stages(draft, |stages| {
            let Operation::SumAudio(sum) = &mut stages[2][0].1[2] else {
                panic!("the sum")
            };
            sum.inputs = [audio_value(1), audio_value(2)].into();
        });
    });
    assert_eq!(
        error,
        VerifyError::WrongSumInputs {
            operation_id: diamond_operation_id(2, 0, 2),
            expected: [3, 2].map(any_audio).into(),
            found: [1, 2].map(any_audio).into(),
        }
    );
}

#[test]
fn a_sum_in_the_wrong_order_is_refused() {
    // The order is by source port: A before B, so the delay of A's wire and then B's value.
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            let Operation::SumAudio(sum) = &mut stages[2][0].1[2] else {
                panic!("the sum")
            };
            sum.inputs = [audio_value(2), audio_value(3)].into();
        });
    });
    assert!(
        matches!(error, VerifyError::WrongSumInputs { ref expected, ref found, .. }
        if **expected == [3, 2].map(any_audio) && **found == [2, 3].map(any_audio)),
        "{error}"
    );
}

#[test]
fn a_delay_of_another_wire_in_a_sum_is_refused() {
    // The sum adds a0 (the value of S) in place of the delay a3.
    let error = refuse(|draft| {
        isolate(draft, 0);
        edit_stages(draft, |stages| {
            let Operation::SumAudio(sum) = &mut stages[2][0].1[2] else {
                panic!("the sum")
            };
            sum.inputs = [audio_value(0), audio_value(2)].into();
        });
    });
    assert!(
        matches!(error, VerifyError::WrongSumInputs { ref expected, ref found, .. }
        if **expected == [3, 2].map(any_audio) && **found == [0, 2].map(any_audio)),
        "{error}"
    );
}

#[test]
fn a_port_with_several_wires_that_reads_no_sum_is_refused() {
    // M's audio input reads the delay a3 directly.
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            let Operation::Call(call) = &mut stages[2][0].1[3] else {
                panic!("M")
            };
            call.audio.inputs = [Input::Value(audio_value(3))].into();
        });
    });
    assert_eq!(
        error,
        VerifyError::WrongInput {
            operation_id: diamond_operation_id(2, 0, 3),
            node: M,
            port_kind: PortKind::AudioInput,
            position: 0,
            expected: Reading::Value(any_audio(4)),
            found: Reading::Value(any_audio(3)),
        }
    );
}

#[test]
fn a_port_with_no_wire_reads_silence_and_a_port_with_one_wire_reads_its_value() {
    // A's input has one wire, from S: reading silence is wrong, as is another value.
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            let Operation::Call(call) = &mut stages[1][0].1[0] else {
                panic!("A")
            };
            call.audio.inputs = [Input::Silence(ChannelCount::STEREO)].into();
        });
    });
    assert_eq!(
        error,
        VerifyError::WrongInput {
            operation_id: diamond_operation_id(1, 0, 0),
            node: A,
            port_kind: PortKind::AudioInput,
            position: 0,
            expected: Reading::Value(any_audio(0)),
            found: Reading::Silence(2),
        }
    );
}

#[test]
fn an_output_that_reads_another_value_than_its_wire_gives_is_refused() {
    let error = refuse(|draft| {
        draft.program.outputs = [GraphOutput {
            node: OUT,
            value: Input::Value(audio_value(4)),
        }]
        .into();
    });
    assert_eq!(
        error,
        VerifyError::WrongOutput {
            output: OUT,
            expected: Reading::Value(any_audio(5)),
            found: Reading::Value(any_audio(4))
        }
    );
}

#[test]
fn an_output_after_a_wait_reads_the_delay_and_not_the_value_it_delays() {
    // O1 waits 200 frames after its sum: it reads a4, the delay, and not a3, the sum.
    let (topology, mut draft, _) = outputs();
    draft.program.outputs = [
        GraphOutput {
            node: O1,
            value: Input::Value(audio_value(3)),
        },
        draft.program.outputs[1],
        draft.program.outputs[2],
        draft.program.outputs[3],
    ]
    .into();
    assert_eq!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::WrongOutput {
            output: O1,
            expected: Reading::Value(any_audio(4)),
            found: Reading::Value(any_audio(3))
        }
    );
}

#[test]
fn a_sum_that_no_port_has_is_refused() {
    let (topology, mut draft) = diamond();
    edit_stages(&mut draft, |stages| {
        stages[2][0].1.insert(
            0,
            Operation::SumAudio(Sum {
                port: Port::new(A, diamond_graph().1.a_in).to_end(),
                inputs: [audio_value(0), audio_value(0)].into(),
                output: audio_value(6),
            }),
        );
    });
    add_audio_value(&mut draft);
    isolate(&mut draft, 0);
    let operation = operation_id_in_stage(&draft, 2, 0, 0);
    assert_eq!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::UnclaimedSum {
            operation_id: operation
        }
    );
}

#[test]
fn the_sum_of_an_output_feeds_its_line_and_each_delay_comes_after_it() {
    // The delay on the line of O1's sum runs before the sum in their task.
    let (topology, mut draft, lines) = outputs();
    edit_stages(&mut draft, |stages| stages[1][1].1.reverse());
    let sum = operation_id_in_stage(&draft, 1, 1, 1);
    let error = Plan::verify(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        draft.clone(),
    )
    .unwrap_err();
    assert_eq!(
        error,
        VerifyError::DelayBeforeFeeder {
            line: AnyLineSource::Audio(lines.after_sum),
            delay: operation_id_in_stage(&draft, 1, 1, 0),
            feeder: sum,
        }
    );
}

#[test]
fn the_sum_that_feeds_a_line_is_the_sum_of_the_ports_wires() {
    // O1's sum adds Q's value twice: it is the sum of no port of the graph, and it feeds O1's line.
    let (topology, mut draft, _) = outputs();
    edit_stages(&mut draft, |stages| {
        let Operation::SumAudio(sum) = &mut stages[1][1].1[0] else {
            panic!("the sum")
        };
        sum.inputs = [audio_value(1), audio_value(1)].into();
    });
    let operation = operation_id_in_stage(&draft, 1, 1, 0);
    assert_eq!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::WrongSumInputs {
            operation_id: operation,
            expected: [0, 1].map(any_audio).into(),
            found: [1, 1].map(any_audio).into(),
        }
    );
}

#[test]
fn the_line_of_an_outputs_sum_needs_a_sum_of_its_port() {
    // The only sum of the outputs fixture fills O2's port instead of O1's: the line of O1's sum has no sum to feed it.
    let (topology, mut draft, _) = outputs();
    edit_stages(&mut draft, |stages| {
        let Operation::SumAudio(sum) = &mut stages[1][1].1[0] else {
            panic!("the sum")
        };
        sum.port = Port::new(O2, sum.port.index);
    });
    assert_eq!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::MissingSum {
            node: O1,
            port_kind: PortKind::AudioInput,
            position: 0,
        }
    );
}

#[test]
fn a_delayed_output_with_one_wire_needs_a_sum_of_its_own() {
    // O3's one wire is delayed, so it takes a sum all the same. Its sum fills O2's port instead.
    let (topology, mut draft, _) = outputs();
    edit_stages(&mut draft, |stages| {
        let Operation::SumAudio(sum) = &mut stages[1][2].1[0] else {
            panic!("the sum")
        };
        sum.port = Port::new(O2, sum.port.index);
    });
    assert_eq!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::MissingSum {
            node: O3,
            port_kind: PortKind::AudioInput,
            position: 0,
        }
    );
}

#[test]
fn two_sums_of_one_port_are_refused_and_a_port_with_one_wire_takes_no_sum() {
    let (topology, mut draft) = crate::fixture::twin_sums();
    edit_stages(&mut draft, |stages| {
        let first_port = match &stages[1][0].1[0] {
            Operation::SumAudio(first) => first.port,
            _ => panic!("the first sum"),
        };
        let Operation::SumAudio(second) = &mut stages[1][0].1[1] else {
            unreachable!()
        };
        second.port = first_port;
    });
    assert!(matches!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::DuplicateSum {
            signal: Signal::Audio,
            ..
        }
    ));
}

#[test]
fn a_task_with_no_operation_is_refused() {
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            stages[1].push((NodeKey::new(5), Vec::new()))
        });
    });
    assert!(
        matches!(error, VerifyError::EmptyTask { task } if task == TaskId::new(3)),
        "{error}"
    );
}

#[test]
fn the_first_failing_check_is_the_error() {
    // A delay of the wrong length is a fault of timing, and the first of the checks below that finds a fault is the error.
    let wrong_delay = |draft: &mut Draft| {
        edit_stages(draft, |stages| {
            let Operation::DelayAudio(delay) = &mut stages[2][0].1[0] else {
                panic!("the delay")
            };
            delay.length = Samples::new(191);
        });
    };
    // Both a value out of range (form) and a wrong delay (timing): the well-formedness check comes first.
    let error = refuse(|draft| {
        wrong_delay(draft);
        edit_stages(draft, |stages| {
            let Operation::SumAudio(sum) = &mut stages[2][0].1[2] else {
                panic!("the sum")
            };
            sum.inputs = [audio_value(3), audio_value(9)].into();
        });
    });
    assert!(matches!(error, VerifyError::UnknownValue { .. }), "{error}");
    // A read before its write (order) and an overlap (storage): the order check comes first.
    let error = refuse(|draft| {
        draft.storage.audio.offsets[3] = 4;
        edit_stages(draft, |stages| stages[2][0].1.reverse());
    });
    assert!(
        matches!(error, VerifyError::ReadBeforeWrite { .. }),
        "{error}"
    );
    // An overlap (storage) and a wrong delay (timing): storage first.
    let error = refuse(|draft| {
        draft.storage.audio.offsets[3] = 4;
        wrong_delay(draft);
    });
    assert!(
        matches!(error, VerifyError::UnorderedOverlap { .. }),
        "{error}"
    );
    // A wrong delay (timing) and a wrong read (lowering): timing first.
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            let Operation::DelayAudio(delay) = &mut stages[2][0].1[0] else {
                panic!("the delay")
            };
            delay.length = Samples::new(191);
        });
        draft.program.outputs = [GraphOutput {
            node: OUT,
            value: Input::Value(audio_value(4)),
        }]
        .into();
    });
    assert!(matches!(error, VerifyError::MissingDelay { .. }), "{error}");
}

#[test]
fn two_ports_with_the_same_wires_have_a_sum_each() {
    let (topology, draft) = crate::fixture::twin_sums();
    Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap();
}

#[test]
fn a_port_that_reads_the_sum_of_another_port_is_refused() {
    // Both inputs of the node read the first sum; the second port reads a value that is not its sum.
    let (topology, mut draft) = crate::fixture::twin_sums();
    edit_stages(&mut draft, |stages| {
        let Operation::Call(call) = &mut stages[1][0].1[2] else {
            panic!("the node")
        };
        call.audio.inputs = [Input::Value(audio_value(2)), Input::Value(audio_value(2))].into();
    });
    let (operation_id, _) = draft
        .tasks
        .operations()
        .find(|(_, operation)| matches!(operation, Operation::Call(call) if call.node == crate::fixture::TWIN))
        .unwrap();
    assert_eq!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::WrongInput {
            operation_id,
            node: crate::fixture::TWIN,
            port_kind: PortKind::AudioInput,
            position: 1,
            expected: Reading::Value(any_audio(3)),
            found: Reading::Value(any_audio(2)),
        }
    );
}

// The sum of events is a count of slots, with no ceiling of its own.

/// The diamond with a further event sum of `sources` copies of `e0` (capacity 16) that writes a value of capacity `out`.
fn with_wide_event_sum(sources: usize, out: u64) -> (Topology, Draft) {
    let (topology, mut draft) = diamond();
    let mut sizes: Vec<_> = draft.program.events.iter().collect();
    sizes.push(Rate::new(out));
    draft.program.events = tutti_graph_spec::ValueSizes::new(sizes);
    // The new value follows the others: the sum reads `e0` as it writes it, so they cannot share slots.
    let mut offsets = draft.storage.events.offsets.to_vec();
    offsets.push(draft.storage.events.len);
    draft.storage.events.offsets = offsets.into();
    draft.storage.events.len += u32::try_from(out).unwrap();
    edit_stages(&mut draft, |stages| {
        stages[2][0].1.insert(
            0,
            Operation::SumEvents(Sum {
                port: Port::new(M, diamond_graph().1.m_events).to_end(),
                inputs: vec![event_value(0); sources].into(),
                output: event_value(2),
            }),
        );
    });
    (topology, draft)
}

#[test]
fn a_wide_sum_of_events_passes_the_form_check() {
    // 65 536 inputs of capacity 16 sum to 1 048 576 slots. The well-formedness check takes the sum, and the lowering check refuses
    // the draft for another reason: no port of the graph has it.
    let (topology, draft) = with_wide_event_sum(65_536, 65_536 * 16);
    let operation = operation_id_in_stage(&draft, 2, 0, 0);
    assert_eq!(
        Plan::verify(&topology, &tutti_graph_spec::Lifetimes::new(), draft).unwrap_err(),
        VerifyError::UnclaimedSum {
            operation_id: operation
        }
    );
}

/// A node with one input and no output runs, and runs once: a draft with two operations for it is refused.
#[test]
fn a_node_with_no_outputs_has_exactly_one_node_call() {
    let (topology, mut draft) = crate::fixture::twin_sums();
    edit_stages(&mut draft, |stages| {
        let again = stages[1][0].1[2].clone();
        stages[1][0].1.push(again);
    });
    let error = Plan::verify(
        &topology,
        &tutti_graph_spec::Lifetimes::new(),
        draft.clone(),
    )
    .unwrap_err();
    assert_eq!(
        error,
        VerifyError::DuplicateNodeCall {
            node: crate::fixture::TWIN,
            first: operation_id_in_stage(&draft, 1, 0, 2),
            second: operation_id_in_stage(&draft, 1, 0, 3)
        }
    );
}

#[test]
fn a_delay_writes_a_value_of_the_size_of_its_line() {
    // The value of the event delay, e1, takes the capacity 8 and its line is of 16.
    let error = refuse(|draft| {
        let mut sizes: Vec<_> = draft.program.events.iter().collect();
        sizes[1] = Rate::new(8);
        draft.program.events = tutti_graph_spec::ValueSizes::new(sizes);
    });
    assert_eq!(
        error,
        VerifyError::OperationSize {
            operation_id: diamond_operation_id(2, 0, 1),
            signal: Signal::Event,
            expected: 16,
            found: 8
        }
    );
}

#[test]
fn an_event_delay_of_the_wrong_length_leaves_the_needed_delay_missing() {
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            let Operation::DelayEvents(delay) = &mut stages[2][0].1[1] else {
                panic!("the event delay")
            };
            delay.length = Samples::new(255);
        });
    });
    assert_eq!(
        error,
        VerifyError::MissingDelay {
            line: AnyLineSource::Event(event_line_s()),
            length: Samples::new(256)
        }
    );
}

#[test]
fn a_missing_sum_leaves_its_value_without_a_writer() {
    let error = refuse(|draft| {
        edit_stages(draft, |stages| {
            stages[2][0].1.remove(2);
        })
    });
    assert_eq!(
        error,
        VerifyError::MissingWriter {
            value: any_audio(4)
        }
    );
}
