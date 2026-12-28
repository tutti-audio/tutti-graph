//! A removed event wire's release: in the last block of the plan that has the wire,
//! `Processor::release` sends over it what the node has to release, and over no other wire.

use std::sync::atomic::Ordering;

use assert_no_alloc::assert_no_alloc;
use tutti_graph::{
    Declaration, EventInPlace, EventInput, EventOutput, EventWriter, FixedRate, Graph, Io, Node,
    PrepareContext, PrepareError, Processor, Renderer, Samples, Timed, Ump,
};

use crate::nodes::{Calls, EventLatency, EventLog, RenderedRecorder, event_log, tagged_note_on};
use crate::rig::{event_wire, graph_f64, key};

/// Frames of every block.
const BLOCK: usize = 16;

/// The word of the note-off tagged `tag`.
fn off(tag: u32) -> u32 {
    0x2080_0000 | tag
}

/// The word of the note-on tagged `tag`.
fn on(tag: u32) -> u32 {
    tagged_note_on(tag).words()[0]
}

/// A source of notes that releases them.
#[derive(Clone)]
struct Player {
    tag: u32,
    /// The blocks, from the first, in which it starts a note at the block's last frame.
    plays: u64,
    /// The releases it asks for, or none for a node with no final call.
    releases: Option<u32>,
    /// The note-offs each `release` and `end` pushes.
    offs: u32,
    /// Whether every block reports idle.
    idle: bool,
    /// Whether `release` panics.
    panics: bool,
    released: Calls,
}

fn player(tag: u32) -> Player {
    Player {
        tag,
        plays: u64::MAX,
        releases: Some(1),
        offs: 1,
        idle: false,
        panics: false,
        released: Calls::new(),
    }
}

struct PlayerProcessor {
    node: Player,
    block: u64,
    out: EventOutput,
}

impl Node<f64> for Player {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.event_output(FixedRate::new(1).unwrap());
        if let Some(releases) = self.releases {
            declaration.set_final_call(FixedRate::new(releases).unwrap());
        }
        Ok((
            declaration,
            Box::new(PlayerProcessor {
                node: self.clone(),
                block: 0,
                out,
            }),
        ))
    }
}

impl PlayerProcessor {
    fn release_into(&mut self, events: &mut EventWriter<'_>) {
        for _ in 0..self.node.offs {
            let _ = events.push(Timed {
                offset: Samples::ZERO,
                value: Ump::from_words(&[off(self.node.tag)]).unwrap(),
            });
        }
    }
}

impl Processor<f64> for PlayerProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let last = Samples::new(io.block_frames().get() - 1);
        if self.block < self.node.plays {
            let _ = io.event_output(self.out).push(Timed {
                offset: last,
                value: tagged_note_on(self.node.tag),
            });
        }
        self.block += 1;
        if self.node.idle {
            io.report_idle();
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut events = io.event_output(self.out);
        self.release_into(&mut events);
    }

    fn release(&mut self, port: EventOutput, events: &mut EventWriter<'_>) {
        assert_eq!(port, self.out);
        self.node.released.0.fetch_add(1, Ordering::Relaxed);
        assert!(!self.node.panics, "the release fails");
        self.release_into(events);
    }
}

/// Renders one block under the allocation gate.
fn block(renderer: &mut Renderer<f64>) {
    assert_no_alloc(|| renderer.render(Samples::new(BLOCK), |_, _, _| {}));
}

/// The events a log has, as `(frame, word)`.
fn events(log: &EventLog) -> Vec<(u64, u32)> {
    log.lock().unwrap().clone()
}

/// The note-offs a log has.
fn offs(log: &EventLog) -> Vec<(u64, u32)> {
    let mut offs = events(log);
    offs.retain(|&(_, word)| word & 0x00f0_0000 == 0x0080_0000);
    offs
}

/// The last frame of the block numbered `n` from 0.
fn last_of(n: u64) -> u64 {
    n * BLOCK as u64 + BLOCK as u64 - 1
}

/// Adds a recorder under `number`.
fn recorder(graph: &mut Graph<f64>, number: u64) -> EventLog {
    let log = event_log();
    graph
        .add(key(number), RenderedRecorder(log.clone(), 0))
        .unwrap();
    log
}

fn connect(graph: &mut Graph<f64>, from: u64, to: u64) {
    graph.connect(event_wire(graph, from, to)).unwrap();
}

fn disconnect(graph: &mut Graph<f64>, from: u64, to: u64) {
    let wire = event_wire(graph, from, to);
    assert!(graph.disconnect(wire).unwrap());
}

#[test]
fn a_disconnected_wire_gets_the_release_after_the_blocks_own_events() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    graph.add(key(1), player(5)).unwrap();
    let log = recorder(&mut graph, 2);
    connect(&mut graph, 1, 2);
    graph.commit().unwrap();
    block(&mut renderer);
    disconnect(&mut graph, 1, 2);
    let removal = graph.commit().unwrap().generation;
    block(&mut renderer);
    assert!(!graph.is_running(removal));
    block(&mut renderer);
    assert!(graph.is_running(removal));
    block(&mut renderer);
    assert_eq!(
        events(&log),
        [
            (last_of(0), on(5)),
            (last_of(1), on(5)),
            (last_of(1), off(5))
        ]
    );
}

#[test]
fn a_wire_the_port_keeps_gets_no_release() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    graph.add(key(1), player(5)).unwrap();
    let kept = recorder(&mut graph, 2);
    let cut = recorder(&mut graph, 3);
    connect(&mut graph, 1, 2);
    connect(&mut graph, 1, 3);
    graph.commit().unwrap();
    block(&mut renderer);
    disconnect(&mut graph, 1, 3);
    graph.commit().unwrap();
    for _ in 0..3 {
        block(&mut renderer);
    }
    assert_eq!(offs(&kept), []);
    assert_eq!(events(&kept).len(), 4);
    assert_eq!(offs(&cut), [(last_of(1), off(5))]);
}

#[test]
fn another_source_into_the_same_input_keeps_its_notes() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    graph.add(key(1), player(5)).unwrap();
    graph.add(key(2), player(6)).unwrap();
    let log = recorder(&mut graph, 3);
    connect(&mut graph, 1, 3);
    connect(&mut graph, 2, 3);
    graph.commit().unwrap();
    block(&mut renderer);
    disconnect(&mut graph, 1, 3);
    graph.commit().unwrap();
    for _ in 0..2 {
        block(&mut renderer);
    }
    assert_eq!(
        events(&log),
        [
            (last_of(0), on(5)),
            (last_of(0), on(6)),
            (last_of(1), on(5)),
            (last_of(1), on(6)),
            (last_of(1), off(5)),
            (last_of(2), on(6)),
        ]
    );
}

#[test]
fn a_node_removed_with_its_wire_is_ended_once_and_not_asked_to_release() {
    // With and without another node taking its key in the same commit.
    for replaced in [false, true] {
        let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
        let node = player(5);
        let released = node.released.clone();
        graph.add(key(1), node).unwrap();
        let log = recorder(&mut graph, 2);
        connect(&mut graph, 1, 2);
        graph.commit().unwrap();
        block(&mut renderer);
        disconnect(&mut graph, 1, 2);
        graph.remove(key(1)).unwrap();
        if replaced {
            graph.add(key(1), player(7)).unwrap();
        }
        graph.commit().unwrap();
        for _ in 0..3 {
            block(&mut renderer);
        }
        assert_eq!(offs(&log), [(BLOCK as u64, off(5))], "replaced {replaced}");
        assert_eq!(released.get(), 0, "replaced {replaced}");
    }
}

#[test]
fn a_release_past_its_room_is_refused_and_counted() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    let node = Player {
        releases: Some(2),
        offs: 3,
        ..player(5)
    };
    graph.add(key(1), node).unwrap();
    let log = recorder(&mut graph, 2);
    connect(&mut graph, 1, 2);
    graph.commit().unwrap();
    block(&mut renderer);
    disconnect(&mut graph, 1, 2);
    graph.commit().unwrap();
    block(&mut renderer);
    assert_eq!(offs(&log).len(), 2);
    assert_eq!(graph.node_metrics(key(1)).unwrap().refused_events(), 1);
}

#[test]
fn an_idle_node_still_releases_and_an_idle_sink_still_hears_it() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    let node = Player {
        plays: 1,
        idle: true,
        ..player(5)
    };
    graph.add(key(1), node).unwrap();
    let log = event_log();
    graph.add(key(2), IdleRecorder(log.clone())).unwrap();
    connect(&mut graph, 1, 2);
    graph.commit().unwrap();
    for _ in 0..3 {
        block(&mut renderer);
    }
    disconnect(&mut graph, 1, 2);
    graph.commit().unwrap();
    block(&mut renderer);
    let words: Vec<u32> = events(&log).into_iter().map(|(_, word)| word).collect();
    assert_eq!(words, [on(5), off(5)]);
}

/// Records the words at its input, with no frame, and reports idle on every call.
struct IdleRecorder(EventLog);
struct IdleRecorderProcessor(EventLog, EventInput);
impl Node<f64> for IdleRecorder {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let input = declaration.event_input();
        Ok((
            declaration,
            Box::new(IdleRecorderProcessor(self.0.clone(), input)),
        ))
    }
}
impl Processor<f64> for IdleRecorderProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut log = self.0.lock().unwrap();
        for event in io.event_input(self.1).iter() {
            if log.len() < log.capacity() {
                log.push((0, event.value.words()[0]));
            }
        }
        drop(log);
        io.report_idle();
    }
}

/// Records the words at an in-place event port.
struct InPlaceRecorder(EventLog);
struct InPlaceRecorderProcessor(EventLog, EventInPlace);
impl Node<f64> for InPlaceRecorder {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let port = declaration.event_in_place(FixedRate::ZERO);
        Ok((
            declaration,
            Box::new(InPlaceRecorderProcessor(self.0.clone(), port)),
        ))
    }
}
impl Processor<f64> for InPlaceRecorderProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut log = self.0.lock().unwrap();
        let mut port = io.event_in_place(self.1);
        for event in port.as_events().iter() {
            if log.len() < log.capacity() {
                log.push((0, event.value.words()[0]));
            }
        }
        port.retain(|_| true);
    }
}

#[test]
fn a_release_reaches_an_in_place_event_port() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    graph.add(key(1), player(5)).unwrap();
    let log = event_log();
    graph.add(key(2), InPlaceRecorder(log.clone())).unwrap();
    connect(&mut graph, 1, 2);
    graph.commit().unwrap();
    disconnect(&mut graph, 1, 2);
    block(&mut renderer);
    graph.commit().unwrap();
    block(&mut renderer);
    let words: Vec<u32> = events(&log).into_iter().map(|(_, word)| word).collect();
    assert_eq!(words, [on(5), on(5), off(5)]);
}

/// Player 1's wire into the recorder is delayed by `delay` for another path, and is removed.
fn delayed(delay: usize, edit_again: bool) {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    graph.add(key(1), player(5)).unwrap();
    graph
        .add(
            key(2),
            Player {
                plays: 0,
                ..player(6)
            },
        )
        .unwrap();
    graph.add(key(3), EventLatency(delay)).unwrap();
    let log = recorder(&mut graph, 4);
    connect(&mut graph, 1, 4);
    connect(&mut graph, 2, 3);
    connect(&mut graph, 3, 4);
    graph.commit().unwrap();
    block(&mut renderer);
    disconnect(&mut graph, 1, 4);
    graph.commit().unwrap();
    block(&mut renderer);
    if edit_again {
        block(&mut renderer);
        graph.add(key(9), player(9)).unwrap();
        graph.commit().unwrap();
    }
    for _ in 0..6 {
        block(&mut renderer);
    }
    let delay = delay as u64;
    assert_eq!(
        events(&log),
        [
            (last_of(0) + delay, on(5)),
            (last_of(1) + delay, on(5)),
            (last_of(1) + delay, off(5)),
        ]
    );
}

#[test]
fn a_release_over_a_delay_shorter_than_the_block_arrives_after_the_delayed_notes() {
    delayed(1, false);
    delayed(5, false);
}

#[test]
fn a_release_over_a_delay_longer_than_the_block_arrives_after_the_delayed_notes() {
    delayed(40, false);
}

#[test]
fn a_release_still_on_its_way_outlives_a_later_commit() {
    delayed(40, true);
}

#[test]
fn a_node_that_asks_for_no_final_call_is_not_asked_to_release() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    let node = Player {
        releases: None,
        ..player(5)
    };
    let released = node.released.clone();
    graph.add(key(1), node).unwrap();
    let log = recorder(&mut graph, 2);
    connect(&mut graph, 1, 2);
    graph.commit().unwrap();
    block(&mut renderer);
    disconnect(&mut graph, 1, 2);
    let removal = graph.commit().unwrap().generation;
    block(&mut renderer);
    assert!(graph.is_running(removal));
    assert_eq!((released.get(), offs(&log).len()), (0, 0));
}

#[test]
fn a_panic_in_a_release_silences_the_node_and_the_next_plan_renders() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    let node = Player {
        panics: true,
        ..player(5)
    };
    graph.add(key(1), node).unwrap();
    let log = recorder(&mut graph, 2);
    let other = recorder(&mut graph, 3);
    connect(&mut graph, 1, 2);
    connect(&mut graph, 1, 3);
    graph.commit().unwrap();
    block(&mut renderer);
    disconnect(&mut graph, 1, 2);
    let removal = graph.commit().unwrap().generation;
    // The panic's message allocates, so this block is outside the gate.
    renderer.render(Samples::new(BLOCK), |_, _, _| {});
    block(&mut renderer);
    assert!(graph.is_running(removal));
    assert!(graph.node_metrics(key(1)).unwrap().has_panicked());
    assert_eq!(offs(&log), []);
    // The block's own events were given before the release was asked for.
    assert_eq!(events(&other).len(), 2);
}

/// Releases over two removed wires, one delayed, into two sinks, over `workers` workers.
fn removal(workers: usize) -> [Vec<(u64, u32)>; 2] {
    let (mut graph, mut renderer, _log) = graph_f64(workers, BLOCK);
    graph.add(key(1), player(5)).unwrap();
    graph.add(key(2), player(6)).unwrap();
    graph.add(key(3), EventLatency(20)).unwrap();
    let first = recorder(&mut graph, 4);
    let second = recorder(&mut graph, 5);
    connect(&mut graph, 1, 4);
    connect(&mut graph, 1, 5);
    connect(&mut graph, 2, 3);
    connect(&mut graph, 3, 4);
    graph.commit().unwrap();
    block(&mut renderer);
    disconnect(&mut graph, 1, 4);
    disconnect(&mut graph, 1, 5);
    graph.commit().unwrap();
    for _ in 0..4 {
        block(&mut renderer);
    }
    [events(&first), events(&second)]
}

#[test]
fn a_release_is_the_same_on_one_thread_and_on_four() {
    let one = removal(0);
    assert_eq!(
        one.clone()
            .map(|log| log.iter().filter(|e| e.1 == off(5)).count()),
        [1, 1]
    );
    assert_eq!(removal(3), one);
}
