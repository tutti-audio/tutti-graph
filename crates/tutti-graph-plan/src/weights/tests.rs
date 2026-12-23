//! D46, R70: the weight of a task is the sum of the weights of its operations, in nanoseconds.

use super::Weights;
use crate::compile;
use core::time::Duration;
use tutti_buffers::ChannelMap;
use tutti_graph_node::{Declaration, FixedRate};
use tutti_graph_spec::{Lifetimes, NodeKey, Operation, Port, Task, Topology, Wire};
use tutti_units::{Latency, Samples};

fn micros(n: u64) -> u128 {
    Duration::from_micros(n).as_nanos()
}

const S: NodeKey = NodeKey::new(1);
const A: NodeKey = NodeKey::new(2);
const B: NodeKey = NodeKey::new(3);
const M: NodeKey = NodeKey::new(4);

/// The model's diamond (part 2c): S(1), A(2) latency 64, B(3) latency 256, M(4) and the output Out(5),
/// all stereo, S's event output of capacity 16 wired to M.
fn diamond() -> Topology {
    let map = ChannelMap::STEREO;
    let declare_node = |latency: usize, event_in: bool, event_out: bool| {
        let mut builder = Declaration::new();
        builder.set_latency(Latency::new(Samples::new(latency)).unwrap());
        builder.audio_output(map);
        if latency > 0 || event_in || !event_out {
            builder.audio_input(map);
        }
        if event_in {
            builder.event_input();
        }
        if event_out {
            builder.event_output(FixedRate::new(16).unwrap());
        }
        builder
    };
    let (s, a, b, m) = (
        declare_node(0, false, true),
        declare_node(64, false, false),
        declare_node(256, false, false),
        declare_node(0, true, false),
    );
    let [s_audio] = s.audio_outputs().indices().unwrap();
    let [s_events] = s.event_outputs().indices().unwrap();
    let [a_in] = a.audio_inputs().indices().unwrap();
    let [a_out] = a.audio_outputs().indices().unwrap();
    let [b_in] = b.audio_inputs().indices().unwrap();
    let [b_out] = b.audio_outputs().indices().unwrap();
    let [m_in] = m.audio_inputs().indices().unwrap();
    let [m_out] = m.audio_outputs().indices().unwrap();
    let [m_events] = m.event_inputs().indices().unwrap();
    let mut topology = Topology::new();
    for (key, declaration) in [(1u64, s), (2, a), (3, b), (4, m)] {
        topology.add_node(NodeKey::new(key), declaration).unwrap();
    }
    let out = topology.add_output(NodeKey::new(5), map).unwrap();
    let key = NodeKey::new;
    for wire in [
        Wire::audio(Port::new(key(1), s_audio), Port::new(key(2), a_in)),
        Wire::audio(Port::new(key(1), s_audio), Port::new(key(3), b_in)),
        Wire::audio(Port::new(key(2), a_out), Port::new(key(4), m_in)),
        Wire::audio(Port::new(key(3), b_out), Port::new(key(4), m_in)),
        Wire::audio(Port::new(key(4), m_out), out),
        Wire::event(Port::new(key(1), s_events), Port::new(key(4), m_events)),
    ] {
        topology.connect(wire).unwrap();
    }
    topology
}

/// The task with the head `head` of the diamond's plan.
fn task_headed_by(head: NodeKey) -> Task {
    let plan = compile(&diamond(), &Lifetimes::new(), &Weights::default()).unwrap();
    plan.draft()
        .tasks
        .tasks()
        .map(|(_, task)| task)
        .find(|task| task.head == head)
        .unwrap()
        .clone()
}

#[test]
fn only_a_node_call_has_a_weight_and_a_task_weighs_the_sum_of_its_operations() {
    let weights = Weights::from_iter([
        (S, Duration::from_micros(10)),
        (A, Duration::from_micros(20)),
        (M, Duration::from_micros(40)),
    ]);
    let task = task_headed_by(M);
    let delays_and_sum: Vec<Operation> = task
        .operations
        .iter()
        .filter(|operation| !matches!(operation, Operation::Call(_)))
        .cloned()
        .collect();
    assert_eq!(delays_and_sum.len(), 3);
    assert_eq!(weights.task_weight_nanos(&Task::new(M, delays_and_sum)), 0);
    assert_eq!(weights.task_weight_nanos(&task), micros(40));
    // B was never measured, so its task is unmeasured.
    assert_eq!(
        weights.task_weight_nanos(&task_headed_by(B)),
        Weights::UNMEASURED.as_nanos()
    );
    let weights = Weights::from_iter([
        (S, Duration::from_micros(10)),
        (A, Duration::from_micros(20)),
        (M, Duration::from_micros(40)),
        (B, Duration::from_micros(7)),
    ]);
    assert_eq!(weights.task_weight_nanos(&task_headed_by(B)), micros(7));
}

#[test]
fn a_task_with_an_unmeasured_operation_is_unmeasured_and_measured_operations_add() {
    let chain = Task::new(
        S,
        task_headed_by(S)
            .operations
            .iter()
            .chain(task_headed_by(A).operations.iter())
            .cloned(),
    );
    let weights = Weights::from_iter([
        (S, Duration::from_micros(10)),
        (A, Duration::from_micros(20)),
    ]);
    assert_eq!(weights.task_weight_nanos(&chain), micros(30));
    // The sum is not saturated: a weight of `Duration::MAX` and one more adds without wrapping or panicking.
    let weights = Weights::from_iter([(S, Duration::MAX), (A, Duration::from_micros(1))]);
    assert_eq!(
        weights.task_weight_nanos(&chain),
        Weights::UNMEASURED.as_nanos() + micros(1)
    );
    let weights = Weights::from_iter([(S, Duration::from_micros(10))]);
    assert_eq!(
        weights.task_weight_nanos(&chain),
        Weights::UNMEASURED.as_nanos() + micros(10)
    );
}
