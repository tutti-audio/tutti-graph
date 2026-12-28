//! A node that carries on another one keeps what its wires hold, and the renderer tells the nodes
//! that ask of each plan it takes.

use std::sync::Arc;
use std::sync::Mutex;

use assert_no_alloc::assert_no_alloc;
use tutti_graph::{
    AudioOutput, ChannelMap, Continuity, Declaration, EventOutput, EventWriter, FixedRate,
    Generation, Graph, Io, Node, NodeKey, Port, PrepareContext, PrepareError, Processor, Renderer,
    Samples, Timed, Ump, Wire,
};
use tutti_graph::{Latency, OutputRate};

const BLOCK: usize = 16;
const NOTE_ON: u32 = 0x2090_3c40;
const NOTE_OFF: u32 = 0x2080_3c40;

/// The note-off a removed wire gets.
const RELEASED: u32 = 0x2080_4000;

fn ump(word: u32) -> Ump {
    Ump::from_words(&[word]).unwrap()
}

/// What the processors saw, in order.
#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Vec<(u32, What)>>>);

#[derive(Clone, Copy, Debug, PartialEq)]
enum What {
    Adopted(Generation),
    Processed,
    Ended,
}

impl Seen {
    fn push(&self, node: u32, what: What) {
        let mut seen = self.0.lock().unwrap();
        // The vector was reserved, so the push frees nothing.
        seen.push((node, what));
    }

    fn take(&self) -> Vec<(u32, What)> {
        let mut seen = self.0.lock().unwrap();
        let taken = seen.clone();
        seen.clear();
        seen.reserve(1000);
        taken
    }
}

/// A node that starts a note in its first block and releases it in its final call, writes `level`
/// on its audio output, and records what it is called for.
#[derive(Clone)]
struct Holder {
    id: u32,
    level: f32,
    continuity: Option<Continuity>,
    asks: bool,
    /// Whether it asks for a final call.
    ends: bool,
    seen: Seen,
}

struct HolderProcessor {
    node: Holder,
    audio: AudioOutput,
    events: EventOutput,
    has_started: bool,
}

impl Node<f32> for Holder {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let audio = declaration.audio_output(ChannelMap::MONO);
        let rate = FixedRate::new(64).unwrap();
        let events = declaration.event_output(OutputRate::from(rate));
        if self.ends {
            declaration.set_final_call(rate);
        }
        if let Some(continuity) = self.continuity {
            declaration.set_continuity(continuity);
        }
        if self.asks {
            declaration.set_adoption_call();
        }
        let processor = HolderProcessor {
            node: self.clone(),
            audio,
            events,
            has_started: false,
        };
        Ok((declaration, Box::new(processor)))
    }
}

impl Processor<f32> for HolderProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        self.node.seen.push(self.node.id, What::Processed);
        io.audio_output(self.audio)
            .plane_mut(0)
            .fill(self.node.level);
        if !std::mem::replace(&mut self.has_started, true) {
            let _ = io
                .event_output(self.events)
                .push(Timed::new(Samples::ZERO, ump(NOTE_ON)));
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, f32>) {
        self.node.seen.push(self.node.id, What::Ended);
        io.audio_output(self.audio).plane_mut(0).fill(0.0);
        let _ = io
            .event_output(self.events)
            .push(Timed::new(Samples::ZERO, ump(NOTE_OFF)));
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        let _ = events.push_at(Samples::ZERO, ump(RELEASED));
    }

    fn adopted(&mut self, generation: Generation) {
        self.node.seen.push(self.node.id, What::Adopted(generation));
    }
}

/// Records the events of its event input, by rendered frame. Its audio input only aligns it with
/// whatever has latency.
struct Listener(Arc<Mutex<Vec<(u64, u32)>>>);

struct ListenerProcessor {
    log: Arc<Mutex<Vec<(u64, u32)>>>,
    input: tutti_graph::EventInput,
    frame: u64,
}

impl Node<f32> for Listener {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        declaration.audio_input(ChannelMap::MONO);
        let input = declaration.event_input();
        let processor = ListenerProcessor {
            log: Arc::clone(&self.0),
            input,
            frame: 0,
        };
        Ok((declaration, Box::new(processor)))
    }
}

impl Processor<f32> for ListenerProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let mut log = self.log.lock().unwrap();
        for event in io.event_input(self.input) {
            log.push((
                self.frame + event.offset.get() as u64,
                event.value.words()[0],
            ));
        }
        self.frame += io.block_frames().get() as u64;
    }
}

/// Passes nothing on, and says it is late by `.0` frames.
struct Late(usize);

struct LateProcessor(AudioOutput);

impl Node<f32> for Late {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        declaration.set_latency(Latency::new(Samples::new(self.0)).unwrap());
        Ok((declaration, Box::new(LateProcessor(out))))
    }
}

impl Processor<f32> for LateProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.audio_output(self.0).plane_mut(0).fill(0.0);
    }
}

struct Rig {
    graph: Graph<f32>,
    renderer: Renderer<f32>,
    seen: Seen,
    heard: Arc<Mutex<Vec<(u64, u32)>>>,
}

const HELD: NodeKey = NodeKey::new(1);
const LISTENER: NodeKey = NodeKey::new(9);

impl Rig {
    fn new() -> Self {
        let parts = Graph::<f32>::builder()
            .max_block(tutti_graph::MaxBlock::new(Samples::new(BLOCK)).unwrap())
            .workers(0)
            .build()
            .unwrap();
        let seen = Seen::default();
        seen.take();
        let mut graph = parts.graph;
        let heard = Arc::new(Mutex::new(Vec::with_capacity(1000)));
        graph.add(LISTENER, Listener(Arc::clone(&heard))).unwrap();
        graph.add(NodeKey::new(8), Late(100)).unwrap();
        let late = graph.topology().declaration(NodeKey::new(8)).unwrap();
        let listener = graph.topology().declaration(LISTENER).unwrap();
        let wire = Wire::audio(
            Port::new(
                NodeKey::new(8),
                late.audio_outputs().indices::<1>().unwrap()[0],
            ),
            Port::new(LISTENER, listener.audio_inputs().indices::<1>().unwrap()[0]),
        );
        graph.connect(wire).unwrap();
        Self {
            graph,
            renderer: parts.renderer,
            seen,
            heard,
        }
    }

    fn holder(&self, id: u32, continuity: Option<Continuity>) -> Holder {
        Holder {
            id,
            level: 0.0,
            continuity,
            asks: true,
            ends: true,
            seen: self.seen.clone(),
        }
    }

    fn connect(&mut self, from: NodeKey) {
        let source = self.graph.topology().declaration(from).unwrap();
        let sink = self.graph.topology().declaration(LISTENER).unwrap();
        let wire = Wire::event(
            Port::new(from, source.event_outputs().indices::<1>().unwrap()[0]),
            Port::new(LISTENER, sink.event_inputs().indices::<1>().unwrap()[0]),
        );
        self.graph.connect(wire).unwrap();
    }

    fn render(&mut self, blocks: usize) {
        for _ in 0..blocks {
            let renderer = &mut self.renderer;
            assert_no_alloc(|| renderer.render(Samples::new(BLOCK), |_, _, _| {}));
        }
        self.graph.reclaim();
    }

    fn heard(&self) -> Vec<(u64, u32)> {
        self.heard.lock().unwrap().clone()
    }
}

/// A source is replaced under its key while its first note is still in a delay line.
fn replace_source(continuity: Option<Continuity>) -> (Vec<(u64, u32)>, Vec<(u32, What)>) {
    let mut rig = Rig::new();
    rig.graph.add(HELD, rig.holder(1, continuity)).unwrap();
    rig.connect(HELD);
    rig.graph.commit().unwrap();
    rig.render(1);
    rig.graph.remove(HELD).unwrap();
    rig.graph.add(HELD, rig.holder(2, continuity)).unwrap();
    rig.connect(HELD);
    rig.graph.commit().unwrap();
    rig.render(12);
    (rig.heard(), rig.seen.take())
}

#[test]
fn a_node_carried_on_gets_no_final_call() {
    // Both notes, 100 frames after they were sent. Nothing released the first, and the new node
    // played from the block that took it.
    let (heard, seen) = replace_source(Some(Continuity::new()));
    assert_eq!(heard, [(100, NOTE_ON), (116, NOTE_ON)]);
    assert!(
        !seen.iter().any(|(_, what)| *what == What::Ended),
        "{seen:?}"
    );

    // Another node: the old one ends its note in a block of its own, and the new one starts after.
    let (heard, seen) = replace_source(None);
    assert_eq!(heard, [(100, NOTE_ON), (116, NOTE_OFF), (132, NOTE_ON)]);
    assert!(seen.contains(&(1, What::Ended)), "{seen:?}");
}

#[test]
fn a_wire_removed_from_a_carried_on_node_is_released() {
    let plugin = Continuity::new();
    let mut rig = Rig::new();
    rig.graph.add(HELD, rig.holder(1, Some(plugin))).unwrap();
    rig.connect(HELD);
    rig.graph.commit().unwrap();
    rig.render(12);
    rig.graph.remove(HELD).unwrap();
    rig.graph.add(HELD, rig.holder(2, Some(plugin))).unwrap();
    // The new node is not wired to the listener.
    rig.graph.commit().unwrap();
    rig.render(12);
    assert_eq!(rig.heard(), [(100, NOTE_ON), (292, RELEASED)]);
}

#[test]
fn each_plan_is_told_to_the_nodes_that_ask_before_they_run() {
    let mut rig = Rig::new();
    let mut silent = rig.holder(2, None);
    silent.asks = false;
    rig.graph.add(HELD, rig.holder(1, None)).unwrap();
    rig.graph.add(NodeKey::new(2), silent).unwrap();
    let first = rig.graph.commit().unwrap().generation;
    rig.render(2);
    let seen = rig.seen.take();
    let of = |seen: &[(u32, What)], id| {
        seen.iter()
            .filter(|(node, _)| *node == id)
            .map(|(_, what)| *what)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        of(&seen, 1),
        [What::Adopted(first), What::Processed, What::Processed]
    );
    assert_eq!(of(&seen, 2), [What::Processed, What::Processed]);

    // A plan that changes something else is told too.
    rig.graph
        .add_output(NodeKey::new(20), ChannelMap::MONO)
        .unwrap();
    let second = rig.graph.commit().unwrap().generation;
    rig.render(1);
    assert_eq!(
        of(&rig.seen.take(), 1),
        [What::Adopted(second), What::Processed]
    );
}

/// Two nodes of one thing are in a plan. The newer one is removed: the older one is told of the
/// plan without it, and can tell that it is the one in use again.
#[test]
fn removing_the_newer_of_two_tells_the_older_one_again() {
    let plugin = Continuity::new();
    let mut rig = Rig::new();
    rig.graph.add(HELD, rig.holder(1, Some(plugin))).unwrap();
    rig.graph.commit().unwrap();
    rig.render(1);
    rig.graph
        .add(NodeKey::new(2), rig.holder(2, Some(plugin)))
        .unwrap();
    rig.graph.commit().unwrap();
    rig.render(1);
    rig.seen.take();
    rig.graph.remove(NodeKey::new(2)).unwrap();
    let last = rig.graph.commit().unwrap().generation;
    rig.render(3);
    let seen = rig.seen.take();
    assert!(seen.contains(&(1, What::Adopted(last))), "{seen:?}");
    assert!(!seen.contains(&(2, What::Adopted(last))), "{seen:?}");
    // It was under its own key, so it was not carried on.
    assert!(seen.contains(&(2, What::Ended)), "{seen:?}");
}

/// The edit that replaces the node also removes a wire from it: the sink of that wire gets the
/// `release` of the new one.
#[test]
fn a_wire_removed_as_its_source_is_carried_on_is_released_once() {
    let plugin = Continuity::new();
    let mut rig = Rig::new();
    rig.graph.add(HELD, rig.holder(1, Some(plugin))).unwrap();
    rig.connect(HELD);
    rig.graph.commit().unwrap();
    rig.render(12);
    rig.graph.remove(HELD).unwrap();
    rig.graph.add(HELD, rig.holder(2, Some(plugin))).unwrap();
    rig.connect(HELD);
    let source = rig.graph.topology().declaration(HELD).unwrap();
    let sink = rig.graph.topology().declaration(LISTENER).unwrap();
    let wire = Wire::event(
        Port::new(HELD, source.event_outputs().indices::<1>().unwrap()[0]),
        Port::new(LISTENER, sink.event_inputs().indices::<1>().unwrap()[0]),
    );
    rig.graph.disconnect(wire).unwrap();
    rig.graph.commit().unwrap();
    rig.render(12);
    assert_eq!(rig.heard(), [(100, NOTE_ON), (292, RELEASED)]);
    assert!(!rig.seen.take().iter().any(|(_, what)| *what == What::Ended));
}

/// The successor asks for no final call, and the edit that brings it removes the wire: the old node
/// sent what still sounds, so it releases it.
#[test]
fn the_old_node_releases_a_wire_that_goes_as_it_is_carried_on() {
    let plugin = Continuity::new();
    let mut rig = Rig::new();
    rig.graph.add(HELD, rig.holder(1, Some(plugin))).unwrap();
    rig.connect(HELD);
    rig.graph.commit().unwrap();
    rig.render(12);
    rig.graph.remove(HELD).unwrap();
    let mut successor = rig.holder(2, Some(plugin));
    successor.ends = false;
    rig.graph.add(HELD, successor).unwrap();
    rig.graph.commit().unwrap();
    rig.render(12);
    assert_eq!(rig.heard(), [(100, NOTE_ON), (292, RELEASED)]);
}

/// Sends four events at the start of its first block, at a rate of four.
struct FourAtOnce(Option<Continuity>);

struct FourProcessor(EventOutput, bool);

impl Node<f32> for FourAtOnce {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let events = declaration.event_output(OutputRate::from(FixedRate::new(4).unwrap()));
        if let Some(continuity) = self.0 {
            declaration.set_continuity(continuity);
        }
        Ok((declaration, Box::new(FourProcessor(events, false))))
    }
}

impl Processor<f32> for FourProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        if !std::mem::replace(&mut self.1, true) {
            for _ in 0..4 {
                let _ = io
                    .event_output(self.0)
                    .push(Timed::new(Samples::ZERO, ump(NOTE_ON)));
            }
        }
    }
}

#[test]
fn a_node_carried_on_counts_what_was_sent_before_against_the_same_rate() {
    for (continuity, refused) in [(Some(Continuity::new()), 4), (None, 0)] {
        let mut rig = Rig::new();
        rig.graph.add(HELD, FourAtOnce(continuity)).unwrap();
        rig.connect(HELD);
        rig.graph.commit().unwrap();
        // Half a block, so that both are within one window of the rate.
        rig.renderer.render(Samples::new(BLOCK / 2), |_, _, _| {});
        rig.graph.remove(HELD).unwrap();
        rig.graph.add(HELD, FourAtOnce(continuity)).unwrap();
        rig.connect(HELD);
        rig.graph.commit().unwrap();
        rig.renderer.render(Samples::new(BLOCK / 2), |_, _, _| {});
        let metrics = rig.graph.node_metrics(HELD).unwrap();
        assert_eq!(metrics.refused_events(), refused, "{continuity:?}");
    }
}
