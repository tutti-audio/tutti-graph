//! D80 (the plan's side): a draining wire delivers from its line through a delay of its own, sizes
//! the line, and counts at its sink; a source pushes its own rate; and the verifier checks a draft
//! against the same lifetimes.

use tutti_buffers::ChannelMap;
use tutti_graph_node::{Declaration, EventSink, EventSource, FixedRate, Rate};
use tutti_graph_plan::{Strategy, Weights, compile, draft};
use tutti_graph_spec::{
    DrainingWire, GenerationRange, Lifetimes, NodeKey, Operation, Plan, Port, Priority, Task,
    TaskGraph, Topology, VerifyError, Wire,
};
use tutti_rt_seqlock::Generation;
use tutti_units::{Latency, Samples};

/// A source S of rate 2 whose events reach M directly, while M's audio comes through a node of 64
/// frames' latency: the event wire is delayed 64 frames, through a line of S.
fn delayed_events() -> (Topology, Port<EventSource>, Port<EventSink>) {
    let mut topology = Topology::new();
    let source = Declaration::builder()
        .event_output(FixedRate::new(2).unwrap())
        .build()
        .unwrap();
    let [events] = source.event_outputs().indices().unwrap();
    let late = Declaration::builder()
        .latency(Latency::new(Samples::new(64)).unwrap())
        .audio_input(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [late_out] = late.audio_outputs().indices().unwrap();
    let sink = Declaration::builder()
        .audio_input(ChannelMap::MONO)
        .event_input()
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [sink_audio] = sink.audio_inputs().indices().unwrap();
    let [sink_events] = sink.event_inputs().indices().unwrap();
    let [sink_out] = sink.audio_outputs().indices().unwrap();
    let (s, l, m) = (NodeKey::new(1), NodeKey::new(2), NodeKey::new(3));
    topology.add_node(s, source).unwrap();
    topology.add_node(l, late).unwrap();
    topology.add_node(m, sink).unwrap();
    let output = topology
        .add_output(NodeKey::new(9), ChannelMap::MONO)
        .unwrap();
    let from = Port::new(s, events);
    topology
        .connect(Wire::event(from, Port::new(m, sink_events)))
        .unwrap();
    topology
        .connect(Wire::audio(
            Port::new(l, late_out),
            Port::new(m, sink_audio),
        ))
        .unwrap();
    topology
        .connect(Wire::audio(Port::new(m, sink_out), output))
        .unwrap();
    (topology, from.end(), Port::new(m, sink_events).end())
}

/// The size and the plans of every event delay in `plan`, in task order.
fn delays(plan: &Plan) -> Vec<(Rate, GenerationRange)> {
    let draft = plan.draft();
    draft
        .tasks
        .operations()
        .filter_map(|(_, operation)| match operation {
            Operation::DelayEvents(delay) => {
                Some((draft.program.events.get(delay.output)?, delay.generations))
            }
            _ => None,
        })
        .collect()
}

/// The wire from `from` to `to`, `length` frames long, of rate `rate`, last in the plan of
/// generation 1.
fn draining(
    from: Port<EventSource>,
    to: Port<EventSink>,
    length: usize,
    rate: u64,
) -> DrainingWire {
    DrainingWire::new(
        from,
        to,
        Samples::new(length),
        Rate::new(rate),
        None,
        Generation::new(1),
    )
}

/// The wire of `delayed_events` entered at generation 2, and it had a wire of rate 5 from the same
/// source before, 64 frames long, draining after generation 1.
fn reconnected(from: Port<EventSource>, to: Port<EventSink>) -> Lifetimes {
    let mut lifetimes = Lifetimes::new();
    lifetimes.record_connection(from, to, Generation::new(2));
    lifetimes.add_draining(draining(from, to, 64, 5));
    lifetimes
}

fn compiled(topology: &Topology, lifetimes: &Lifetimes) -> Plan {
    compile(
        topology,
        lifetimes,
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap()
}

#[test]
fn a_draining_wire_has_a_delay_of_its_own_and_sizes_the_line_but_not_the_push_limit_or_other_delays()
 {
    let (topology, from, to) = delayed_events();
    let plain = compiled(&topology, &Lifetimes::new());
    assert_eq!(delays(&plain), [(Rate::new(2), GenerationRange::ALL)]);

    let plan = compiled(&topology, &reconnected(from, to));
    let mut found = delays(&plan);
    found.sort();
    let since = GenerationRange::starting_at(Generation::new(2));
    let before = draining(from, to, 64, 5).generations();
    let mut expected = [(Rate::new(2), since), (Rate::new(5), before)];
    expected.sort();
    // One delay for each range of plans, each as large as the rate of its wire; the line keeps the
    // 5 of the old wire.
    assert_eq!(found, expected);
    assert_eq!(plan.event_lines().get(from).unwrap().size, Rate::new(5));
    // What the node may push is its own rate.
    assert_eq!(plan.event_rate(from), Some(Rate::new(2)));
}

/// A source of rate 2 delayed 64 frames into the in-place event port of node 3, which takes no more
/// than its rate: the delay of the wire is as large as the source's rate, not as the line, which a
/// draining wire of rate 10 from the source into node 4 keeps larger.
#[test]
fn a_delay_into_an_in_place_port_is_as_large_as_its_wire_while_a_draining_wire_widens_the_line() {
    let mut topology = Topology::new();
    let source = Declaration::builder()
        .event_output(FixedRate::new(2).unwrap())
        .build()
        .unwrap();
    let [events] = source.event_outputs().indices().unwrap();
    let late = Declaration::builder()
        .latency(Latency::new(Samples::new(64)).unwrap())
        .audio_output(ChannelMap::MONO)
        .build()
        .unwrap();
    let [late_out] = late.audio_outputs().indices().unwrap();
    let edit = Declaration::builder()
        .audio_input(ChannelMap::MONO)
        .event_in_place(FixedRate::ZERO)
        .build()
        .unwrap();
    let [edit_audio] = edit.audio_inputs().indices().unwrap();
    let [edit_events] = edit.event_in_place().indices().unwrap();
    let other = Declaration::builder().event_input().build().unwrap();
    let [other_events] = other.event_inputs().indices().unwrap();
    topology.add_node(NodeKey::new(1), source).unwrap();
    topology.add_node(NodeKey::new(2), late).unwrap();
    topology.add_node(NodeKey::new(3), edit).unwrap();
    topology.add_node(NodeKey::new(4), other).unwrap();
    let from = Port::new(NodeKey::new(1), events);
    topology
        .connect(Wire::event(from, Port::new(NodeKey::new(3), edit_events)))
        .unwrap();
    topology
        .connect(Wire::audio(
            Port::new(NodeKey::new(2), late_out),
            Port::new(NodeKey::new(3), edit_audio),
        ))
        .unwrap();
    let mut lifetimes = Lifetimes::new();
    lifetimes.add_draining(draining(
        from.end(),
        Port::new(NodeKey::new(4), other_events).end(),
        64,
        10,
    ));
    let plan = compiled(&topology, &lifetimes);
    let mut found = delays(&plan);
    found.sort();
    let mut expected = [
        (Rate::new(2), GenerationRange::ALL),
        (
            Rate::new(10),
            draining(
                from.end(),
                Port::new(NodeKey::new(4), other_events).end(),
                64,
                10,
            )
            .generations(),
        ),
    ];
    expected.sort();
    assert_eq!(found, expected);
    assert_eq!(
        plan.event_lines().get(from.end()).unwrap().size,
        Rate::new(10)
    );
}

#[test]
fn a_draft_without_the_draining_wire_is_refused() {
    let (topology, from, to) = delayed_events();
    let lifetimes = reconnected(from, to);
    let without = draft(
        &topology,
        &Lifetimes::new(),
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    assert!(Plan::verify(&topology, &lifetimes, without).is_err());
    let with = draft(
        &topology,
        &lifetimes,
        &Weights::default(),
        &Strategy::default(),
    )
    .unwrap();
    assert!(Plan::verify(&topology, &lifetimes, with).is_ok());
}

#[test]
fn a_draining_wire_from_a_removed_node_reads_a_line_nothing_feeds() {
    let (topology, from, to) = delayed_events();
    let gone = Port::new(NodeKey::new(7), from.index);
    let mut lifetimes = Lifetimes::new();
    lifetimes.add_draining(draining(gone, to, 64, 3));
    let plan = compiled(&topology, &lifetimes);
    assert_eq!(plan.event_lines().get(gone).unwrap().size, Rate::new(3));
    assert_eq!(plan.event_rate(gone), None);
    assert_eq!(delays(&plan).len(), 2);
}

#[test]
fn a_draining_wire_with_no_line_has_no_delay() {
    let (topology, from, to) = delayed_events();
    let gone = Port::new(NodeKey::new(7), from.index);
    let mut lifetimes = Lifetimes::new();
    lifetimes.add_draining(draining(gone, to, 0, 3));
    let plan = compiled(&topology, &lifetimes);
    assert_eq!(delays(&plan), [(Rate::new(2), GenerationRange::ALL)]);
    assert!(plan.event_lines().get(gone).is_none());
}

/// Two unwired relays, node 1 first in the order, and a draining wire of 16 frames from node 2 into
/// node 1.
fn later_feeder() -> (Topology, Lifetimes) {
    let mut topology = Topology::new();
    for n in [1, 2] {
        let declaration = Declaration::builder()
            .event_input()
            .event_output(FixedRate::new(2).unwrap())
            .build()
            .unwrap();
        topology.add_node(NodeKey::new(n), declaration).unwrap();
    }
    let declaration = topology.declaration(NodeKey::new(1)).unwrap();
    let [input] = declaration.event_inputs().indices().unwrap();
    let [output] = declaration.event_outputs().indices().unwrap();
    let mut lifetimes = Lifetimes::new();
    lifetimes.add_draining(draining(
        Port::new(NodeKey::new(2), output).end(),
        Port::new(NodeKey::new(1), input).end(),
        16,
        2,
    ));
    (topology, lifetimes)
}

#[test]
fn a_draining_wire_from_a_node_later_in_the_order_runs_before_that_node_feeds_its_line() {
    let (topology, lifetimes) = later_feeder();
    // The verifier refuses a delay of a draining wire that may run beside its line's feed.
    for strategy in [Strategy::dataflow(), Strategy::staged()] {
        let plan = compile(&topology, &lifetimes, &Weights::default(), &strategy).unwrap();
        assert_eq!(delays(&plan).len(), 1);
    }
}

/// The draft of `a_draining_wire_from_a_node_later_in_the_order_runs_before_that_node_feeds_its_line`
/// rebuilt as two tasks under `edges`: task 0 holds the delay of the draining wire and node 1, task 1
/// the call of node 2, which feeds the line.
fn reordered(edges: &[(usize, usize)]) -> Result<Plan, VerifyError> {
    let (topology, lifetimes) = later_feeder();
    let mut draft = draft(
        &topology,
        &lifetimes,
        &Weights::default(),
        &Strategy::dataflow(),
    )
    .unwrap();
    // Every operation but the call of node 2 goes in task 0, that call in task 1.
    let feeds = |operation: &Operation| matches!(operation, Operation::Call(process) if process.node == NodeKey::new(2));
    let operations: Vec<Operation> = draft
        .tasks
        .operations()
        .map(|(_, operation)| operation.clone())
        .collect();
    let (feed, rest): (Vec<Operation>, Vec<Operation>) = operations
        .into_iter()
        .partition(|operation| feeds(operation));
    assert!(
        rest.iter()
            .any(|operation| matches!(operation, Operation::DelayEvents(_)))
    );
    let tasks = vec![
        Task::new(NodeKey::new(1), rest),
        Task::new(NodeKey::new(2), feed),
    ];
    // A task is pushed after the task an edge orders it after.
    let order = if edges.contains(&(1, 0)) {
        [1, 0]
    } else {
        [0, 1]
    };
    let mut tasks: Vec<Option<Task>> = tasks.into_iter().map(Some).collect();
    draft.tasks = TaskGraph::build(|graph| {
        let mut placed = [None, None];
        for (rank, position) in order.into_iter().enumerate() {
            let after: Vec<_> = edges
                .iter()
                .filter(|&&(_, to)| to == position)
                .map(|&(from, _)| placed[from].expect("pushed first"))
                .collect();
            let task = tasks[position].take().expect("each task once");
            placed[position] = Some(graph.push(task, Priority::new(2 - rank as u32), after));
        }
    });
    Plan::verify(&topology, &lifetimes, draft)
}

#[test]
fn a_draining_wires_delay_runs_before_or_after_the_feed_of_its_line_but_never_beside_it() {
    assert!(reordered(&[(0, 1)]).is_ok());
    assert!(reordered(&[(1, 0)]).is_ok());
    assert!(matches!(
        reordered(&[]),
        Err(VerifyError::DrainingDelayUnordered { .. })
    ));
}

#[test]
fn a_nodes_event_rates_come_in_port_order_outputs_then_in_place_ports() {
    let declaration = Declaration::builder()
        .event_in_place(FixedRate::new(7).unwrap())
        .event_output(FixedRate::new(3).unwrap())
        .event_output(FixedRate::new(4).unwrap())
        .build()
        .unwrap();
    let [first, second] = declaration.event_outputs().indices().unwrap();
    let [in_place] = declaration.event_in_place().indices().unwrap();
    let mut topology = Topology::new();
    topology.add_node(NodeKey::new(5), declaration).unwrap();
    let plan = compiled(&topology, &Lifetimes::new());
    let rates: Vec<(EventSource, Rate)> = plan.event_rates(NodeKey::new(5)).collect();
    assert_eq!(
        rates,
        [
            (EventSource::from(first), Rate::new(3)),
            (EventSource::from(second), Rate::new(4)),
            (EventSource::from(in_place), Rate::new(7)),
        ]
    );
}
