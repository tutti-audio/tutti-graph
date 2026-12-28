//! Commits: tickets, adoption, the latency, refusals and the order of the tasks.

use crate::rig::{
    BLOCK, PremadeNode, add_constant, add_speaker, config, declaration_with_latency, graph, render,
};
use tutti_graph::GraphParts;
use tutti_graph::Samples;
use tutti_graph::{
    AddError, ChannelMap, CommitError, EditError, Graph, Node, NodeKey, PrepareContext,
    PrepareError,
};
use tutti_graph::{CompileError, FixedRate, Port, RelativeRate, Wire};
use tutti_graph::{Declaration, DeclarationError, Processor};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{MAX_PORTS_PER_KIND, PortKind, TooManyPorts};

/// Prepares a node the graph gave back, as the graph prepares one.
fn prepare(
    node: &mut Box<dyn Node<f32>>,
) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
    prepare_alone(node, &config())
}

#[test]
fn a_commit_is_heard_from_the_block_that_adopts_it_and_its_ticket_reads_adopted_from_then() {
    let (mut graph, mut renderer, _log) = graph();
    let source = add_constant(&mut graph, 1, 0, 0.5);
    add_speaker(&mut graph, 9, source);
    let ticket = graph.commit().unwrap().generation;
    assert!(!graph.is_running(ticket));
    let heard = render(&mut renderer, BLOCK, 9);
    assert!(graph.is_running(ticket));
    assert_eq!(heard, [0.5; BLOCK]);
}

#[test]
fn a_commit_with_no_edit_sends_nothing_and_returns_the_last_ticket() {
    let (mut graph, _renderer, _log) = graph();
    let source = add_constant(&mut graph, 1, 0, 0.5);
    add_speaker(&mut graph, 9, source);
    let ticket = graph.commit().unwrap().generation;
    // Not adopted yet, so a send would be refused: none is made.
    assert_eq!(graph.commit().unwrap().generation, ticket);
}

#[test]
fn a_commit_while_the_last_is_not_adopted_replaces_it() {
    let (mut graph, mut renderer, _log) = graph();
    let output = graph.add_output(NodeKey::new(9), ChannelMap::MONO).unwrap();
    let first = add_constant(&mut graph, 1, 0, 0.5);
    graph.connect(Wire::audio(first, output)).unwrap();
    let ticket = graph.commit().unwrap().generation;
    graph.remove(NodeKey::new(1)).unwrap();
    let second = add_constant(&mut graph, 2, 0, 0.25);
    graph.connect(Wire::audio(second, output)).unwrap();
    let next = graph.commit().unwrap().generation;
    assert!(next.has_reached(ticket) && next != ticket);
    assert_eq!(render(&mut renderer, BLOCK, 9), [0.25; BLOCK]);
}

#[test]
fn the_latency_is_the_alignment_of_the_plan_last_committed_before_it_is_adopted() {
    let (mut graph, _renderer, _log) = graph();
    let source = add_constant(&mut graph, 1, 24, 0.5);
    add_speaker(&mut graph, 9, source);
    assert_eq!(graph.output_latency().get(), Samples::ZERO);
    graph.commit().unwrap();
    assert_eq!(graph.output_latency().get(), Samples::new(24));
}

#[test]
fn a_node_the_graph_refuses_comes_back_and_the_graph_is_unchanged() {
    let (mut graph, _renderer, _log) = graph();
    let mut declaration = declaration_with_latency(0);
    declaration.audio_output(ChannelMap::MONO);
    graph
        .add(
            NodeKey::new(1),
            PremadeNode::new(declaration.clone(), |_| {}),
        )
        .unwrap();
    let before = graph.topology().clone();

    // A key already taken: the node is never prepared, so it comes back ready to prepare.
    let taken = graph.add(NodeKey::new(1), PremadeNode::new(declaration, |_| {}));
    let Err(AddError::Edit(EditError::DuplicateNode(key), mut node)) = taken else {
        panic!("a taken key is refused by name: {taken:?}");
    };
    assert_eq!(key, NodeKey::new(1));
    assert!(prepare(&mut node).is_ok());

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
            _: &mut PrepareContext<'_>,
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
    let panicked = graph.add(NodeKey::new(3), Panics);
    assert!(matches!(
        panicked,
        Err(AddError::Prepare(PrepareError::Panicked, _))
    ));
    assert_eq!(*graph.topology(), before);
}

#[test]
fn a_declaration_that_fails_its_check_is_refused_by_name_and_the_node_comes_back() {
    let (mut graph, _renderer, _log) = graph();
    let before = graph.topology().clone();

    let mut crowded = declaration_with_latency(0);
    for _ in 0..=MAX_PORTS_PER_KIND {
        crowded.audio_output(ChannelMap::MONO);
    }
    let refused = graph.add(NodeKey::new(1), PremadeNode::new(crowded.clone(), |_| {}));
    let Err(AddError::Prepare(error, mut node)) = refused else {
        panic!("too many ports are refused: {refused:?}");
    };
    assert!(
        matches!(
            error,
            PrepareError::Declaration(DeclarationError::TooManyPorts(TooManyPorts {
                port_kind: PortKind::AudioOutput,
                count,
            })) if count == MAX_PORTS_PER_KIND + 1
        ),
        "{error:?}"
    );
    // The node's processor was made and is dropped unrun: the node, prepared once, is spent.
    assert!(prepare(&mut node).is_err());

    // A relative rate that names a port the node lacks.
    let mut lacking = declaration_with_latency(0);
    let ghost = Declaration::new().event_input();
    let out = lacking.event_output(RelativeRate::new(FixedRate::ZERO).with_term(ghost, 1));
    let refused = graph.add(NodeKey::new(1), PremadeNode::new(lacking, |_| {}));
    assert!(
        matches!(
            refused,
            Err(AddError::Prepare(
                PrepareError::Declaration(DeclarationError::UnknownRateInput { output, .. }),
                _
            )) if output == out
        ),
        "{refused:?}"
    );

    // Nothing was added, so the key is free and the graph is as it was.
    assert_eq!(*graph.topology(), before);
    let mut fine = declaration_with_latency(0);
    fine.audio_output(ChannelMap::MONO);
    graph
        .add(NodeKey::new(1), PremadeNode::new(fine, |_| {}))
        .unwrap();
}

/// A chain of sources and gains whose samples are not round numbers, into the output 99.
fn add_busy_nodes(graph: &mut Graph<f32>) {
    let output = graph
        .add_output(NodeKey::new(99), ChannelMap::MONO)
        .unwrap();
    for key in 1..=6u64 {
        let mut declaration = declaration_with_latency(0);
        let input = declaration.audio_input(ChannelMap::MONO);
        let out = declaration.audio_output(ChannelMap::MONO);
        graph
            .add(
                NodeKey::new(key),
                PremadeNode::new(declaration, move |io| {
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
fn a_commit_ordered_by_measured_times_renders_the_same_bits() {
    let bits = |again: bool, workers: usize| {
        let GraphParts {
            mut graph,
            mut renderer,
            log: _log,
            ..
        } = Graph::<f32>::builder()
            .workers(workers)
            .max_block(crate::rig::max_block(crate::rig::BLOCK))
            .build()
            .unwrap();
        add_busy_nodes(&mut graph);
        let first = graph.commit().unwrap().generation;
        let mut heard = render(&mut renderer, BLOCK * 3, 99);
        if again {
            // The nodes are measured now. The edit is a node nothing hears.
            add_constant(&mut graph, 98, 0, 0.5);
            let next = graph.commit().unwrap().generation;
            assert!(next.has_reached(first) && next != first);
        }
        heard.extend(render(&mut renderer, BLOCK * 3 + 5, 99));
        heard.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
    };
    let plain = bits(false, 0);
    assert!(plain.iter().any(|&x| x != 0));
    assert_eq!(bits(true, 0), plain);
    // With two workers the graph starts itself.
    assert_eq!(bits(true, 2), plain);
}

#[test]
fn a_commit_names_the_one_it_replaced() {
    let (mut graph, mut renderer, _log) = graph();
    let source = add_constant(&mut graph, 1, 0, 0.5);
    add_speaker(&mut graph, 9, source);
    let first = graph.commit().unwrap();
    assert_eq!(first.replaced, None, "there was none before it");
    add_constant(&mut graph, 2, 0, 0.25);
    let second = graph.commit().unwrap();
    assert_eq!(second.replaced, Some(first.generation));
    add_constant(&mut graph, 3, 0, 0.25);
    let third = graph.commit().unwrap();
    assert_eq!(third.replaced, Some(second.generation));
    let unchanged = graph.commit().unwrap();
    assert_eq!(
        (unchanged.generation, unchanged.replaced),
        (third.generation, None),
        "nothing to send"
    );
    assert!(!graph.is_running(first.generation));
    render(&mut renderer, BLOCK, 9);
    assert!(graph.is_running(first.generation) && graph.is_running(third.generation));
    add_constant(&mut graph, 4, 0, 0.25);
    assert_eq!(
        graph.commit().unwrap().replaced,
        None,
        "the last one was taken"
    );
}

#[test]
fn a_disconnect_of_a_wire_that_is_not_there_leaves_nothing_to_commit() {
    let (mut graph, mut renderer, _log) = graph();
    let source = add_constant(&mut graph, 1, 0, 0.5);
    let output = add_speaker(&mut graph, 9, source);
    let ticket = graph.commit().unwrap().generation;
    render(&mut renderer, BLOCK, 9);
    let other = add_constant(&mut graph, 2, 0, 0.25);
    let ticket = {
        let added = graph.commit().unwrap().generation;
        assert_ne!(added, ticket);
        render(&mut renderer, BLOCK, 9);
        added
    };
    assert!(!graph.disconnect(Wire::audio(other, output)).unwrap());
    assert_eq!(graph.commit().unwrap().generation, ticket);
    assert!(graph.disconnect(Wire::audio(source, output)).unwrap());
    assert_ne!(graph.commit().unwrap().generation, ticket);
    assert_eq!(render(&mut renderer, BLOCK, 9), [0.0; BLOCK]);
}

#[test]
fn a_refused_edit_leaves_the_graph_and_nothing_to_commit() {
    let (mut graph, mut renderer, _log) = graph();
    let source = add_constant(&mut graph, 1, 0, 0.5);
    let output = add_speaker(&mut graph, 9, source);
    let ticket = graph.commit().unwrap().generation;
    render(&mut renderer, BLOCK, 9);
    let before = graph.topology().clone();
    assert_eq!(
        graph.remove(NodeKey::new(5)),
        Err(EditError::UnknownNode(NodeKey::new(5)))
    );
    assert!(graph.add_output(NodeKey::new(9), ChannelMap::MONO).is_err());
    assert!(graph.add_output(NodeKey::new(1), ChannelMap::MONO).is_err());
    assert!(graph.connect(Wire::audio(source, output)).is_err());
    let elsewhere = Port::new(NodeKey::new(5), source.index);
    assert!(graph.disconnect(Wire::audio(elsewhere, output)).is_err());
    assert_eq!(*graph.topology(), before);
    assert_eq!(graph.commit().unwrap().generation, ticket);
}

#[test]
fn a_commit_once_the_renderer_is_dropped_is_refused_by_name_and_frees_what_it_built() {
    let (mut graph, renderer, _log) = graph();
    let source = add_constant(&mut graph, 1, 0, 0.5);
    add_speaker(&mut graph, 9, source);
    drop(renderer);
    assert!(matches!(graph.commit(), Err(CommitError::Disconnected)));
    assert_eq!(graph.memory().allocated(), 0);
}

#[test]
fn a_rate_that_saturates_is_refused_at_compile_and_the_running_plan_stays() {
    let (mut graph, mut renderer, _log) = graph();
    let source = add_constant(&mut graph, 1, 0, 0.5);
    add_speaker(&mut graph, 9, source);
    let ticket = graph.commit().unwrap().generation;
    render(&mut renderer, BLOCK, 9);
    // A source of the largest rate, 2^20, and two relays that each multiply it by 2^32 - 1: past u64.
    let mut declaration = declaration_with_latency(0);
    let out = declaration.event_output(FixedRate::new(1 << 20).unwrap());
    graph
        .add(NodeKey::new(2), PremadeNode::new(declaration, |_| {}))
        .unwrap();
    let mut from = Port::new(NodeKey::new(2), out);
    for key in [3, 4] {
        let mut declaration = declaration_with_latency(0);
        let input = declaration.event_input();
        let next =
            declaration.event_output(RelativeRate::new(FixedRate::ZERO).with_term(input, u32::MAX));
        graph
            .add(NodeKey::new(key), PremadeNode::new(declaration, |_| {}))
            .unwrap();
        graph
            .connect(Wire::event(from, Port::new(NodeKey::new(key), input)))
            .unwrap();
        from = Port::new(NodeKey::new(key), next);
    }
    let refused = graph.commit();
    assert!(
        matches!(
            refused,
            Err(CommitError::Compile(
                CompileError::EventRateSaturated { .. }
            ))
        ),
        "{refused:?}"
    );
    assert_eq!(render(&mut renderer, BLOCK, 9), [0.5; BLOCK]);
    assert!(graph.is_running(ticket));
}

#[test]
fn a_spawn_handler_starts_every_worker_and_the_graph_starts_none() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let started = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&started);
    let GraphParts {
        mut graph,
        mut renderer,
        log: _log,
        ..
    } = Graph::<f32>::builder()
        .workers(3)
        .spawn_handler(move |worker| {
            counter.fetch_add(1, Ordering::Relaxed);
            std::thread::Builder::new()
                .name(worker.name())
                .spawn(move || worker.run())
                .map(drop)
        })
        .max_block(crate::rig::max_block(crate::rig::BLOCK))
        .build()
        .unwrap();
    assert_eq!(started.load(Ordering::Relaxed), 3);
    let source = add_constant(&mut graph, 1, 0, 0.5);
    add_speaker(&mut graph, 9, source);
    graph.commit().unwrap();
    assert_eq!(render(&mut renderer, BLOCK, 9), [0.5; BLOCK]);
    // The graph started no thread, so it asked for no priority.
    assert_eq!(graph.workers_without_priority(), 0);
}
