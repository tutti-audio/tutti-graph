//! The memory: what a commit takes, what `reclaim` gives back, the old values of the cells the
//! nodes read included, and the limit.

use crate::nodes::{Counter, EventLatency, LatencyDelay, OncePerBlockSource, Recorder, event_log};
use crate::rig::{
    BLOCK, FnProcessor, PremadeNode, add_constant, add_speaker, declaration_with_latency, graph,
    key, render, render_bits,
};
use arc_lend::{Publisher, Reader};
use std::sync::{Arc, Weak};
use tutti_graph::GraphParts;
use tutti_graph::port::{AudioSink, AudioSource};
use tutti_graph::{
    AddError, AllocError, AudioInput, AudioOutput, BuildError, ChannelMap, CommitError,
    Declaration, Graph, Node, NodeKey, Port, PrepareContext, PrepareError, Processor, Renderer,
    Wire,
};
use tutti_graph_node::MAX_PORTS_PER_KIND;

/// Adds under `key` a mono node of `latency` frames that writes silence, and returns its input and its output.
fn add_relay(
    graph: &mut Graph<f32>,
    key: u64,
    latency: usize,
) -> (Port<AudioInput>, Port<AudioOutput>) {
    let mut declaration = declaration_with_latency(latency);
    let input = declaration.audio_input(ChannelMap::MONO);
    let out = declaration.audio_output(ChannelMap::MONO);
    let key = NodeKey::new(key);
    graph
        .add(
            key,
            PremadeNode::new(declaration, move |io| {
                let (_, mut outputs) = io.audio();
                outputs.get_mut(out).plane_mut(0).fill(0.0);
            }),
        )
        .unwrap();
    (Port::new(key, input), Port::new(key, out))
}

/// The wire between two ports.
fn audio(from: Port<impl Into<AudioSource>>, to: Port<impl Into<AudioSink>>) -> Wire {
    Wire::audio(from, to)
}

#[test]
fn reclaim_frees_what_the_renderer_let_go_of_and_nothing_before_it_is_let_go() {
    // What the graph that stays takes on its own.
    let (mut alone, mut alone_renderer, _log) = graph();
    let source = add_constant(&mut alone, 1, 0, 0.5);
    add_speaker(&mut alone, 9, source);
    alone.commit().unwrap();
    render(&mut alone_renderer, BLOCK, 9);
    alone.reclaim();
    let kept = alone.memory().allocated();

    let (mut graph, mut renderer, _log) = graph();
    let source = add_constant(&mut graph, 1, 0, 0.5);
    let output = add_speaker(&mut graph, 9, source);
    // A second source, which gives the first a delay line, and which the next commit removes.
    let late = add_constant(&mut graph, 2, 40, 0.25);
    graph.connect(Wire::audio(late, output)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer, BLOCK, 9);
    let both = graph.memory().allocated();
    graph.remove(NodeKey::new(2)).unwrap();
    graph.commit().unwrap();
    // The replaced instance is the renderer's until it adopts the new one.
    graph.reclaim();
    assert!(graph.memory().allocated() > both);
    render(&mut renderer, BLOCK, 9);
    graph.reclaim();
    assert_eq!(graph.memory().allocated(), kept);
    assert_eq!(graph.memory().capacity(), alone.memory().capacity());
}

#[test]
fn a_commit_the_memory_limit_cannot_place_is_refused_by_name_and_the_running_plan_stays() {
    let GraphParts {
        mut graph,
        mut renderer,
        log: _log,
        ..
    } = Graph::<f32>::builder()
        .workers(0)
        .memory_limit(64 * 1024)
        .max_block(crate::rig::max_block(crate::rig::BLOCK))
        .build()
        .unwrap();
    let output = graph.add_output(NodeKey::new(9), ChannelMap::MONO).unwrap();
    let source = add_constant(&mut graph, 1, 0, 0.5);
    graph.connect(Wire::audio(source, output)).unwrap();
    let ticket = graph.commit().unwrap().generation;
    render(&mut renderer, BLOCK, 9);
    // A latency of a second makes the source's line 48 000 frames: 192 000 bytes of f32.
    let late = add_constant(&mut graph, 2, 48_000, 0.25);
    graph.connect(Wire::audio(late, output)).unwrap();
    let refused = graph.commit();
    assert!(
        matches!(
            refused,
            Err(CommitError::Build(BuildError::Alloc(
                AllocError::NoRoom { .. }
            )))
        ),
        "{refused:?}"
    );
    assert!(graph.memory().capacity() <= 64 * 1024);
    assert_eq!(render(&mut renderer, BLOCK, 9), [0.5; BLOCK]);
    assert!(graph.is_running(ticket));
    // The edit waits: removing the late source commits.
    graph.remove(NodeKey::new(2)).unwrap();
    assert!(graph.commit().is_ok());
}

#[test]
fn reclaim_frees_the_arenas_nothing_points_into() {
    // A line of ten seconds, 1 920 000 bytes of f32.
    const LINE: usize = 480_000 * size_of::<f32>();
    let (mut graph, mut renderer, _log) = graph();
    let source = add_constant(&mut graph, 1, 0, 0.5);
    let output = add_speaker(&mut graph, 9, source);
    let late = add_constant(&mut graph, 2, 480_000, 0.25);
    graph.connect(Wire::audio(late, output)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer, BLOCK, 9);
    assert!(graph.memory().capacity() >= LINE);
    // Every node and output removed: what stays allocated is the empty graph's few bytes.
    for key in [1, 2, 9] {
        graph.remove(NodeKey::new(key)).unwrap();
    }
    graph.commit().unwrap();
    render(&mut renderer, BLOCK, 9);
    assert!(graph.memory().capacity() >= LINE);
    graph.reclaim();
    assert!(graph.memory().capacity() < LINE);
}

#[test]
fn latencies_that_sum_past_any_memory_are_refused_by_name_and_the_running_plan_stays() {
    let largest = u32::MAX as usize;
    let GraphParts {
        mut graph,
        mut renderer,
        log: _log,
        ..
    } = Graph::<f32>::builder()
        .workers(0)
        .memory_limit(64 * 1024)
        .max_block(crate::rig::max_block(crate::rig::BLOCK))
        .build()
        .unwrap();
    let output = graph.add_output(NodeKey::new(9), ChannelMap::MONO).unwrap();
    let near = add_constant(&mut graph, 3, 0, 0.5);
    graph.connect(Wire::audio(near, output)).unwrap();
    let ticket = graph.commit().unwrap().generation;
    assert_eq!(render(&mut renderer, BLOCK, 9), [0.5; BLOCK]);
    assert!(graph.is_running(ticket));
    // Two chained nodes of the largest latency: the wire of the near source waits twice that, past any memory.
    let far = add_constant(&mut graph, 1, largest, 0.25);
    let (into_relay, from_relay) = add_relay(&mut graph, 2, largest);
    graph.connect(audio(far, into_relay)).unwrap();
    graph.connect(audio(from_relay, output)).unwrap();
    let refused = graph.commit();
    assert!(
        matches!(
            refused,
            Err(CommitError::Build(BuildError::Alloc(
                AllocError::NoRoom { .. }
            )))
        ),
        "{refused:?}"
    );
    assert!(graph.memory().capacity() <= 64 * 1024);
    assert_eq!(render(&mut renderer, BLOCK, 9), [0.5; BLOCK]);
    // The edit waits: removing both far nodes commits.
    graph.remove(NodeKey::new(1)).unwrap();
    graph.remove(NodeKey::new(2)).unwrap();
    assert!(graph.commit().is_ok());
}

#[test]
fn removing_a_wire_that_raises_a_wait_past_the_limit_is_refused_at_the_commit_and_the_wire_back_commits()
 {
    const LIMIT: usize = 2 * 1024;
    let GraphParts {
        mut graph,
        mut renderer,
        log: _log,
        ..
    } = Graph::<f32>::builder()
        .workers(0)
        .memory_limit(LIMIT)
        .max_block(crate::rig::max_block(crate::rig::BLOCK))
        .build()
        .unwrap();
    let output = graph.add_output(NodeKey::new(9), ChannelMap::MONO).unwrap();
    // A source of 500 frames feeds a relay, which meets a source of 600 frames at the output:
    // the relay's wire waits 100 frames.
    let slow = add_constant(&mut graph, 1, 500, 0.25);
    let (into_relay, from_relay) = add_relay(&mut graph, 2, 0);
    let late = add_constant(&mut graph, 3, 600, 0.5);
    let feed = audio(slow, into_relay);
    graph.connect(feed).unwrap();
    graph.connect(audio(from_relay, output)).unwrap();
    graph.connect(audio(late, output)).unwrap();
    let ticket = graph.commit().unwrap().generation;
    render(&mut renderer, BLOCK, 9);
    assert!(graph.is_running(ticket));
    // Removing the wire into the relay makes the relay's wire wait 600 frames: more than the limit holds.
    assert!(graph.disconnect(feed).unwrap());
    let refused = graph.commit();
    assert!(
        matches!(
            refused,
            Err(CommitError::Build(BuildError::Alloc(
                AllocError::NoRoom { .. }
            )))
        ),
        "{refused:?}"
    );
    assert!(graph.memory().capacity() <= LIMIT);
    render(&mut renderer, BLOCK, 9);
    assert!(graph.is_running(ticket));
    // The wire back brings the graph under the limit again.
    graph.connect(feed).unwrap();
    assert!(graph.commit().is_ok());
}

/// What a [`CellNode`]'s processor does with its reader at each call.
type Read = fn(&mut Reader<u32>, &Publisher<u32>);

/// A node of no port whose processor reads `cell` as `read` says.
struct CellNode {
    cell: Publisher<u32>,
    read: Read,
}

impl Node<f32> for CellNode {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let (mut reader, cell, read) = (cx.reader(&self.cell), self.cell.clone(), self.read);
        Ok((
            Declaration::new(),
            Box::new(FnProcessor(move |_: &mut tutti_graph::Io<'_, '_, f32>| {
                read(&mut reader, &cell);
            })),
        ))
    }
}

/// Publishes 1 while a loan borrows 0, so 0 is retired and only a later reclaim frees it.
fn publish_under_a_loan(reader: &mut Reader<u32>, cell: &Publisher<u32>) {
    let loan = reader.lend();
    if *loan == 0 {
        cell.publish(1);
        assert_eq!(*loan, 0);
    }
}

/// Leaves the value it reads announced after the call, as a node does with a value that rarely
/// changes: the reader keeps it until its next call or its drop.
fn read_cached(reader: &mut Reader<u32>, _: &Publisher<u32>) {
    let _ = reader.lend_cached();
}

/// A cell of 0, and a `Weak` of that first value, which upgrades until the value is freed.
fn cell() -> (Publisher<u32>, Weak<u32>) {
    let first = Arc::new(0);
    let freed = Arc::downgrade(&first);
    (Publisher::from_arc(first), freed)
}

/// Commits the graph and renders the block that adopts it.
fn commit_and_render(graph: &mut Graph<f32>, renderer: &mut Renderer<f32>) {
    graph.commit().unwrap();
    render(renderer, BLOCK, 9);
}

#[test]
fn reclaim_frees_a_value_retired_while_a_node_borrowed_it() {
    let (mut graph, mut renderer, _log) = graph();
    let (cell, first) = cell();
    let node = CellNode {
        cell: cell.clone(),
        read: publish_under_a_loan,
    };
    // Boxed, so the node is named through the `Node` of a box.
    graph.add(NodeKey::new(1), Box::new(node)).unwrap();
    commit_and_render(&mut graph, &mut renderer);
    assert_eq!(cell.retired_len(), 1);
    assert!(first.upgrade().is_some());
    graph.reclaim();
    assert_eq!(cell.retired_len(), 0);
    assert!(first.upgrade().is_none());
}

#[test]
fn the_cell_of_a_removed_node_is_reclaimed_once_its_instance_comes_back() {
    let (mut graph, mut renderer, _log) = graph();
    let (cell, first) = cell();
    let node = CellNode {
        cell: cell.clone(),
        read: publish_under_a_loan,
    };
    graph.add(NodeKey::new(1), node).unwrap();
    commit_and_render(&mut graph, &mut renderer);
    // Removed before any reclaim: the value is still retired, and nothing publishes again.
    graph.remove(NodeKey::new(1)).unwrap();
    commit_and_render(&mut graph, &mut renderer);
    assert!(first.upgrade().is_some());
    graph.reclaim();
    assert!(first.upgrade().is_none());
}

#[test]
fn reclaim_drops_the_readers_of_a_returned_instance_before_it_reclaims_the_cells() {
    let (mut graph, mut renderer, _log) = graph();
    let (cell, first) = cell();
    let node = CellNode {
        cell: cell.clone(),
        read: read_cached,
    };
    graph.add(NodeKey::new(1), node).unwrap();
    commit_and_render(&mut graph, &mut renderer);
    graph.remove(NodeKey::new(1)).unwrap();
    graph.commit().unwrap();
    cell.publish(1);
    // The renderer has the node still, and its reader announces the first value.
    graph.reclaim();
    assert!(first.upgrade().is_some());
    render(&mut renderer, BLOCK, 9);
    // One call: the instance comes back, its reader goes, and the value goes with it.
    graph.reclaim();
    assert!(first.upgrade().is_none());
}

#[test]
fn a_node_added_again_names_its_cell_once_and_a_dropped_cell_is_forgotten() {
    let (mut graph, mut renderer, _log) = graph();
    let (shared, _first) = cell();
    for _ in 0..50 {
        // One node over a cell that lives on, and one over a cell that goes with its node.
        for (key, cell) in [(1, shared.clone()), (2, cell().0)] {
            let node = CellNode {
                cell,
                read: read_cached,
            };
            graph.add(NodeKey::new(key), node).unwrap();
        }
        commit_and_render(&mut graph, &mut renderer);
        for key in [1, 2] {
            graph.remove(NodeKey::new(key)).unwrap();
        }
        commit_and_render(&mut graph, &mut renderer);
        graph.reclaim();
    }
    let shown = format!("{graph:?}");
    assert!(shown.contains("cells: Collector { cells: 1 }"), "{shown}");
}

/// A [`CellNode`] whose first `prepare` declares more outputs than a node may have, so the graph
/// refuses it after it has named its cell.
struct RefusedOnce {
    node: CellNode,
    prepared: u32,
}

impl Node<f32> for RefusedOnce {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let (mut declaration, processor) = self.node.prepare(cx)?;
        if self.prepared == 0 {
            for _ in 0..=MAX_PORTS_PER_KIND {
                declaration.audio_output(ChannelMap::MONO);
            }
        }
        self.prepared += 1;
        Ok((declaration, processor))
    }
}

#[test]
fn a_node_refused_and_added_again_names_its_cell_once() {
    let (mut graph, _renderer, _log) = graph();
    let (cell, _first) = cell();
    let node = RefusedOnce {
        node: CellNode {
            cell,
            read: read_cached,
        },
        prepared: 0,
    };
    let Err(AddError::Prepare(PrepareError::Declaration(_), node)) =
        graph.add(NodeKey::new(1), node)
    else {
        panic!("the first declaration has too many outputs");
    };
    graph.add(NodeKey::new(1), node).unwrap();
    let shown = format!("{graph:?}");
    assert!(shown.contains("cells: Collector { cells: 1 }"), "{shown}");
}

/// A node that builds its reader and then panics, still in `prepare`.
struct PanickingAfterItsCell(Publisher<u32>);

impl Node<f32> for PanickingAfterItsCell {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let _reader = cx.reader(&self.0);
        panic!("no processor to give");
    }
}

#[test]
fn a_node_that_panics_as_it_names_its_cells_is_refused_and_the_graph_is_unchanged() {
    let (mut graph, _renderer, _log) = graph();
    let before = graph.topology().clone();
    let (cell, _first) = cell();
    let refused = graph.add(NodeKey::new(1), PanickingAfterItsCell(cell));
    assert!(
        matches!(refused, Err(AddError::Prepare(PrepareError::Panicked, _))),
        "{refused:?}"
    );
    assert_eq!(*graph.topology(), before);
}

/// The plan sent is not taken yet when the next commit fails: it stays sent.
#[test]
fn a_commit_that_fails_leaves_the_untaken_one_to_be_taken() {
    let GraphParts {
        mut graph,
        mut renderer,
        log: _log,
        ..
    } = Graph::<f32>::builder()
        .workers(0)
        .memory_limit(64 * 1024)
        .max_block(crate::rig::max_block(crate::rig::BLOCK))
        .build()
        .unwrap();
    let output = graph.add_output(NodeKey::new(9), ChannelMap::MONO).unwrap();
    let source = add_constant(&mut graph, 1, 0, 0.5);
    graph.connect(Wire::audio(source, output)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer, BLOCK, 9);
    // Not taken: a second source.
    let second = add_constant(&mut graph, 3, 0, 0.125);
    graph.connect(Wire::audio(second, output)).unwrap();
    let sent = graph.commit().unwrap().generation;
    let late = add_constant(&mut graph, 2, 48_000, 0.25);
    graph.connect(Wire::audio(late, output)).unwrap();
    assert!(graph.commit().is_err());
    assert_eq!(render(&mut renderer, BLOCK, 9), [0.625; BLOCK]);
    assert!(graph.is_running(sent));
    graph.remove(NodeKey::new(2)).unwrap();
    graph.remove(NodeKey::new(3)).unwrap();
    assert!(graph.commit().is_ok());
    assert_eq!(render(&mut renderer, BLOCK, 9), [0.5; BLOCK]);
}

/// The plan sent is not taken yet when a commit fails: the next commit that succeeds replaces it.
#[test]
fn a_commit_after_one_that_failed_replaces_the_untaken_one() {
    let GraphParts {
        mut graph,
        mut renderer,
        log: _log,
        ..
    } = Graph::<f32>::builder()
        .workers(0)
        .memory_limit(64 * 1024)
        .max_block(crate::rig::max_block(crate::rig::BLOCK))
        .build()
        .unwrap();
    let output = graph.add_output(NodeKey::new(9), ChannelMap::MONO).unwrap();
    let source = add_constant(&mut graph, 1, 0, 0.5);
    graph.connect(Wire::audio(source, output)).unwrap();
    let sent = graph.commit().unwrap().generation;
    let late = add_constant(&mut graph, 2, 48_000, 0.25);
    graph.connect(Wire::audio(late, output)).unwrap();
    assert!(graph.commit().is_err());
    graph.remove(NodeKey::new(2)).unwrap();
    let second = add_constant(&mut graph, 3, 0, 0.125);
    graph.connect(Wire::audio(second, output)).unwrap();
    assert_eq!(graph.commit().unwrap().replaced, Some(sent));
    assert_eq!(render(&mut renderer, BLOCK, 9), [0.625; BLOCK]);
}

/// A commit that fails while another waits leaves the graph as the waiting one has it: once that
/// is taken, a later commit carries on from its delay lines, as if nothing had failed.
#[test]
fn a_commit_that_fails_leaves_the_delay_lines_of_the_untaken_one() {
    let heard = |fail: bool| {
        let GraphParts {
            mut graph,
            mut renderer,
            log: _log,
            ..
        } = Graph::<f32>::builder()
            .workers(0)
            .memory_limit(64 * 1024)
            .max_block(crate::rig::max_block(crate::rig::BLOCK))
            .build()
            .unwrap();
        let output = graph.add_output(NodeKey::new(9), ChannelMap::MONO).unwrap();
        let source = add_constant(&mut graph, 1, 0, 0.5);
        graph.connect(Wire::audio(source, output)).unwrap();
        graph.commit().unwrap();
        render(&mut renderer, BLOCK, 9);
        // Not taken: a source with a latency, which gives the first one a delay line.
        let delayed = add_constant(&mut graph, 3, 100, 0.125);
        graph.connect(Wire::audio(delayed, output)).unwrap();
        graph.commit().unwrap();
        if fail {
            let too_late = add_constant(&mut graph, 2, 48_000, 0.25);
            graph.connect(Wire::audio(too_late, output)).unwrap();
            assert!(graph.commit().is_err());
            graph.remove(NodeKey::new(2)).unwrap();
        }
        let mut heard = Vec::new();
        for _ in 0..3 {
            heard.extend(render(&mut renderer, BLOCK, 9));
        }
        add_constant(&mut graph, 4, 0, 0.0);
        graph.commit().unwrap();
        for _ in 0..4 {
            heard.extend(render(&mut renderer, BLOCK, 9));
        }
        heard
    };
    assert_eq!(heard(true), heard(false));
}

/// A commit that fails while another waits leaves the wires as the waiting one has them: once
/// that is taken, a later commit carries the events on as if nothing had failed.
#[test]
fn a_commit_that_fails_leaves_the_wires_of_the_untaken_one() {
    let recorded = |fail: bool| {
        let GraphParts {
            mut graph,
            mut renderer,
            log: _log,
            ..
        } = Graph::<f64>::builder()
            .workers(0)
            .memory_limit(512 * 1024)
            .max_block(crate::rig::max_block(crate::rig::BLOCK))
            .build()
            .unwrap();
        let events = event_log();
        graph.add(key(1), OncePerBlockSource(5)).unwrap();
        graph.add(key(2), Recorder(events.clone())).unwrap();
        graph.connect_events(key(1), key(2)).unwrap();
        graph.commit().unwrap();
        render_bits(&mut renderer, crate::rig::BLOCK);
        // Not taken: a second way into the recorder, with a latency.
        graph.add(key(3), EventLatency(100)).unwrap();
        graph.connect_events(key(1), key(3)).unwrap();
        graph.connect_events(key(3), key(2)).unwrap();
        graph.commit().unwrap();
        if fail {
            graph.add(key(4), LatencyDelay(200_000)).unwrap();
            graph.add(key(5), Counter(1.0)).unwrap();
            graph.add_output(key(9), ChannelMap::MONO).unwrap();
            graph.connect_audio(key(5), key(4)).unwrap();
            graph.connect_audio(key(4), key(9)).unwrap();
            graph.connect_audio(key(5), key(9)).unwrap();
            assert!(matches!(graph.commit(), Err(CommitError::Build(_))));
            for node in [4, 5, 9] {
                graph.remove(key(node)).unwrap();
            }
        }
        render_bits(&mut renderer, crate::rig::BLOCK);
        graph.commit().unwrap();
        for _ in 0..20 {
            render_bits(&mut renderer, crate::rig::BLOCK);
        }
        events.lock().unwrap().clone()
    };
    let with_no_failure = recorded(false);
    assert!(!with_no_failure.is_empty());
    assert_eq!(recorded(true), with_no_failure);
}
