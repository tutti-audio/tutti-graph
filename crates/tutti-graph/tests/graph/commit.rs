//! Commits: tickets, adoption, the latency, refusals and the order of the tasks.

use crate::rig::{BLOCK, Prepared, config, constant, declare, graph, render, speaker};
use tutti_graph::{
    AddError, ChannelMap, CommitError, EditError, Graph, Node, NodeKey, PrepareError,
};
use tutti_graph::{Port, Wire};
use tutti_units::Samples;

#[test]
fn a_commit_is_heard_from_the_block_that_adopts_it_and_its_ticket_reads_adopted_from_then() {
    let (mut graph, mut renderer, _log) = graph();
    let source = constant(&mut graph, 1, 0, 0.5);
    speaker(&mut graph, 9, source);
    let ticket = graph.commit().unwrap();
    assert!(!graph.is_adopted(ticket));
    let heard = render(&mut renderer, BLOCK, 9);
    assert!(graph.is_adopted(ticket));
    assert_eq!(heard, [0.5; BLOCK]);
}

#[test]
fn a_commit_with_no_edit_sends_nothing_and_returns_the_last_ticket() {
    let (mut graph, _renderer, _log) = graph();
    let source = constant(&mut graph, 1, 0, 0.5);
    speaker(&mut graph, 9, source);
    let ticket = graph.commit().unwrap();
    // Not adopted yet, so a send would be refused: none is made.
    assert_eq!(graph.commit().unwrap(), ticket);
}

#[test]
fn a_commit_while_the_last_is_not_adopted_is_refused_and_its_edits_wait_for_the_next() {
    let (mut graph, mut renderer, _log) = graph();
    let output = graph.add_output(NodeKey::new(9), ChannelMap::MONO).unwrap();
    let first = constant(&mut graph, 1, 0, 0.5);
    graph.connect(Wire::audio(first, output)).unwrap();
    let ticket = graph.commit().unwrap();
    graph.remove(NodeKey::new(1)).unwrap();
    let second = constant(&mut graph, 2, 0, 0.25);
    graph.connect(Wire::audio(second, output)).unwrap();
    assert!(matches!(graph.commit(), Err(CommitError::InFlight)));
    assert_eq!(render(&mut renderer, BLOCK, 9), [0.5; BLOCK]);
    let next = graph.commit().unwrap();
    assert!(next.has_reached(ticket) && next != ticket);
    assert_eq!(render(&mut renderer, BLOCK, 9), [0.25; BLOCK]);
}

#[test]
fn the_latency_is_the_alignment_of_the_plan_last_committed_before_it_is_adopted() {
    let (mut graph, _renderer, _log) = graph();
    let source = constant(&mut graph, 1, 24, 0.5);
    speaker(&mut graph, 9, source);
    assert_eq!(graph.latency().get(), Samples::ZERO);
    graph.commit().unwrap();
    assert_eq!(graph.latency().get(), Samples::new(24));
}

#[test]
fn a_node_the_graph_refuses_comes_back_and_the_graph_is_unchanged() {
    let (mut graph, _renderer, _log) = graph();
    let declaration = declare(0).audio_output(ChannelMap::MONO).build().unwrap();
    graph
        .add(NodeKey::new(1), Prepared::new(declaration.clone(), |_| {}))
        .unwrap();
    let before = graph.topology().clone();

    // A key already taken: the node is never prepared, so it comes back ready to prepare.
    let taken = graph.add(NodeKey::new(1), Prepared::new(declaration, |_| {}));
    let Err(AddError::Edit(EditError::DuplicateNode(key), mut node)) = taken else {
        panic!("a taken key is refused by name: {taken:?}");
    };
    assert_eq!(key, NodeKey::new(1));
    assert!(node.prepare(&config()).is_ok());

    // A node that fails, then one that panics, in `prepare`.
    let failed = graph.add(NodeKey::new(2), node);
    assert!(matches!(
        failed,
        Err(AddError::Prepare(PrepareError::Failed(_), _))
    ));
    struct Panics;
    impl Node<f32> for Panics {
        fn prepare(
            &mut self,
            _: &tutti_graph::RenderConfig,
        ) -> Result<
            (
                tutti_graph::Declaration,
                Box<dyn tutti_graph::Processor<f32>>,
            ),
            PrepareError,
        > {
            panic!("the node fails to prepare");
        }
    }
    let panicked = graph.add(NodeKey::new(3), Box::new(Panics));
    assert!(matches!(
        panicked,
        Err(AddError::Prepare(PrepareError::Panicked, _))
    ));
    assert_eq!(*graph.topology(), before);
}

/// A chain of sources and gains whose samples are not round numbers, into the output 99.
fn busy(graph: &mut Graph<f32>) {
    let output = graph
        .add_output(NodeKey::new(99), ChannelMap::MONO)
        .unwrap();
    for key in 1..=6u64 {
        let declaration = declare(0)
            .audio_input(ChannelMap::MONO)
            .audio_output(ChannelMap::MONO)
            .build()
            .unwrap();
        let [input] = declaration.audio_inputs().indices().unwrap();
        let [out] = declaration.audio_outputs().indices().unwrap();
        graph
            .add(
                NodeKey::new(key),
                Prepared::new(declaration, move |io| {
                    let frame = io.output_frame().get();
                    let (inputs, mut outputs) = io.audio();
                    let source = inputs.get(input);
                    for (i, sample) in outputs.get_mut(out).plane_mut(0).iter_mut().enumerate() {
                        let t = (frame + i as u64) as f32 * 0.013 + key as f32 * 0.7;
                        *sample = source.plane(0)[i] * 0.91 + t.sin() * 0.37;
                    }
                }),
            )
            .unwrap();
        if key % 2 == 0 {
            graph
                .connect(Wire::audio(
                    Port::new(NodeKey::new(key - 1), out),
                    Port::new(NodeKey::new(key), input),
                ))
                .unwrap();
        }
        graph
            .connect(Wire::audio(Port::new(NodeKey::new(key), out), output))
            .unwrap();
    }
}

#[test]
fn a_rebalance_sends_a_new_plan_that_renders_the_same_bits() {
    let bits = |rebalance: bool, workers: usize| {
        let (mut graph, mut renderer, _log) = Graph::<f32>::builder()
            .workers(workers)
            .build(config())
            .unwrap();
        busy(&mut graph);
        let first = graph.commit().unwrap();
        let mut heard = render(&mut renderer, BLOCK * 3, 99);
        if rebalance {
            let next = graph.rebalance().unwrap();
            assert!(next.has_reached(first) && next != first);
        }
        heard.extend(render(&mut renderer, BLOCK * 3 + 5, 99));
        heard.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
    };
    let plain = bits(false, 0);
    assert!(plain.iter().any(|&x| x != 0));
    assert_eq!(bits(true, 0), plain);
    // The graph starts the workers itself, and joins them once the renderer is dropped.
    assert_eq!(bits(true, 2), plain);
}

#[test]
fn a_disconnect_of_a_wire_that_is_not_there_leaves_nothing_to_commit() {
    let (mut graph, mut renderer, _log) = graph();
    let source = constant(&mut graph, 1, 0, 0.5);
    let output = speaker(&mut graph, 9, source);
    let ticket = graph.commit().unwrap();
    render(&mut renderer, BLOCK, 9);
    let other = constant(&mut graph, 2, 0, 0.25);
    let ticket = {
        let added = graph.commit().unwrap();
        assert_ne!(added, ticket);
        render(&mut renderer, BLOCK, 9);
        added
    };
    assert!(!graph.disconnect(Wire::audio(other, output)).unwrap());
    assert_eq!(graph.commit().unwrap(), ticket);
    assert!(graph.disconnect(Wire::audio(source, output)).unwrap());
    assert_ne!(graph.commit().unwrap(), ticket);
    assert_eq!(render(&mut renderer, BLOCK, 9), [0.0; BLOCK]);
}
