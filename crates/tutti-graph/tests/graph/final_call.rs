//! A node's final call: the last block of the plan that still has a removed node, in which
//! `Processor::end` releases what the node started.

use assert_no_alloc::assert_no_alloc;
use tutti_graph::{
    ChannelMap, Declaration, EventOutput, FixedRate, Io, Node, Port, PrepareContext, PrepareError,
    Processor, Renderer, Samples, Timed, Ump, Wire,
};

use crate::nodes::{
    EventLatency, EventLog, NegativeZero, RenderedRecorder, event_log, tagged_note_on,
};
use crate::rig::{Bits, event_wire, graph_f64, key, render_bits};

/// Frames of every block.
const BLOCK: usize = 16;

/// The word of the note-off numbered `tag`.
fn note_off(tag: u32) -> u32 {
    0x2080_0000 | tag
}

/// What [`Sounding`] does.
#[derive(Clone, Copy)]
struct Holds {
    /// The rate of its event output.
    rate: u32,
    /// The releases of its final call.
    releases: u32,
    /// The note-ons of each block, at the block's last frame.
    notes: u32,
    /// Whether every block reports idle.
    idle: bool,
    /// Whether its final call panics.
    panics: bool,
}

const ONE_NOTE: Holds = Holds {
    rate: 1,
    releases: 1,
    notes: 0,
    idle: false,
    panics: false,
};

/// A node that starts notes and releases them in its final call: `releases` note-offs at offset 0,
/// numbered from `tag`. It writes `1.0` on its audio output, and `0.5` in its final call.
#[derive(Clone, Copy)]
struct Sounding {
    holds: Holds,
    tag: u32,
}

struct SoundingProcessor {
    node: Sounding,
    audio: tutti_graph::AudioOutput,
    events: EventOutput,
}

impl Node<f64> for Sounding {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let audio = declaration.audio_output(ChannelMap::MONO);
        let events = declaration.event_output(FixedRate::new(self.holds.rate).unwrap());
        declaration.set_final_call(FixedRate::new(self.holds.releases).unwrap());
        Ok((
            declaration,
            Box::new(SoundingProcessor {
                node: *self,
                audio,
                events,
            }),
        ))
    }
}

impl Processor<f64> for SoundingProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let last = Samples::new(io.block_frames().get() - 1);
        io.audio().1.get_mut(self.audio).plane_mut(0).fill(1.0);
        let mut out = io.event_output(self.events);
        for _ in 0..self.node.holds.notes {
            let _ = out.push(Timed {
                offset: last,
                value: tagged_note_on(self.node.tag),
            });
        }
        if self.node.holds.idle {
            io.report_idle();
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, f64>) {
        assert!(!self.node.holds.panics, "the final call fails");
        io.audio().1.get_mut(self.audio).plane_mut(0).fill(0.5);
        let mut out = io.event_output(self.events);
        for n in 0..self.node.holds.releases {
            let _ = out.push(Timed {
                offset: Samples::ZERO,
                value: Ump::from_words(&[note_off(self.node.tag + n)]).unwrap(),
            });
        }
    }
}

fn sounding(holds: Holds, tag: u32) -> Sounding {
    Sounding { holds, tag }
}

/// Renders one block of `BLOCK` frames under the allocation gate, and returns the bits of every
/// output.
fn block(renderer: &mut Renderer<f64>) -> Bits {
    let mut outputs: Vec<(u64, [u64; BLOCK])> = Vec::with_capacity(8);
    assert_no_alloc(|| {
        renderer.render(Samples::new(BLOCK), |_, output, planes| {
            let mut bits = [0; BLOCK];
            for (to, from) in bits.iter_mut().zip(planes.plane(0)) {
                *to = from.to_bits();
            }
            outputs.push((output.get(), bits));
        });
    });
    outputs
        .into_iter()
        .map(|(key, bits)| (key, bits.to_vec()))
        .collect()
}

/// The note-offs a log has, as `(frame, word)`.
fn offs(log: &EventLog) -> Vec<(u64, u32)> {
    let log = log.lock().unwrap();
    log.iter()
        .copied()
        .filter(|&(_, word)| word & 0x00f0_0000 == 0x0080_0000)
        .collect()
}

/// The end of the block numbered `n` from 0.
fn start_of(n: u64) -> u64 {
    n * BLOCK as u64
}

#[test]
fn a_removed_node_releases_its_note_in_the_last_block_of_the_plan_that_has_it() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    let log = event_log();
    graph.add(key(1), sounding(ONE_NOTE, 5)).unwrap();
    graph.add(key(2), RenderedRecorder(log.clone(), 0)).unwrap();
    graph.connect(event_wire(&graph, 1, 2)).unwrap();
    graph.commit().unwrap();
    block(&mut renderer);
    assert_eq!(offs(&log), []);
    graph.remove(key(1)).unwrap();
    let removal = graph.commit().unwrap().generation;
    block(&mut renderer);
    assert_eq!(offs(&log), [(start_of(1), note_off(5))]);
    assert!(!graph.is_running(removal));
    block(&mut renderer);
    assert!(graph.is_running(removal));
    block(&mut renderer);
    // Once, and never again.
    assert_eq!(offs(&log).len(), 1);
}

#[test]
fn a_release_crosses_a_compensated_event_wire_that_outlives_its_source() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    let log = event_log();
    // Longer than a block, so the release leaves the line in the next plan.
    let delay = 20;
    graph.add(key(1), sounding(ONE_NOTE, 5)).unwrap();
    graph.add(key(2), sounding(ONE_NOTE, 9)).unwrap();
    graph.add(key(3), EventLatency(delay)).unwrap();
    graph.add(key(4), RenderedRecorder(log.clone(), 0)).unwrap();
    graph.connect(event_wire(&graph, 2, 3)).unwrap();
    graph.connect(event_wire(&graph, 3, 4)).unwrap();
    graph.connect(event_wire(&graph, 1, 4)).unwrap();
    graph.commit().unwrap();
    block(&mut renderer);
    graph.remove(key(1)).unwrap();
    graph.commit().unwrap();
    for _ in 0..4 {
        block(&mut renderer);
    }
    assert_eq!(offs(&log), [(start_of(1) + delay as u64, note_off(5))]);
}

#[test]
fn a_release_uses_the_wires_the_same_commit_disconnects() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    let log = event_log();
    graph.add(key(1), sounding(ONE_NOTE, 5)).unwrap();
    graph.add(key(2), RenderedRecorder(log.clone(), 0)).unwrap();
    let wire = event_wire(&graph, 1, 2);
    graph.connect(wire).unwrap();
    graph.commit().unwrap();
    block(&mut renderer);
    assert!(graph.disconnect(wire).unwrap());
    graph.remove(key(1)).unwrap();
    graph.commit().unwrap();
    block(&mut renderer);
    block(&mut renderer);
    assert_eq!(offs(&log), [(start_of(1), note_off(5))]);
}

#[test]
fn a_node_replaced_under_its_key_is_ended_and_its_successor_is_not() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    let log = event_log();
    graph.add(key(1), sounding(ONE_NOTE, 5)).unwrap();
    graph.add(key(2), RenderedRecorder(log.clone(), 0)).unwrap();
    graph.connect(event_wire(&graph, 1, 2)).unwrap();
    graph.commit().unwrap();
    block(&mut renderer);
    graph.remove(key(1)).unwrap();
    graph.add(key(1), sounding(ONE_NOTE, 7)).unwrap();
    graph.connect(event_wire(&graph, 1, 2)).unwrap();
    graph.commit().unwrap();
    for _ in 0..3 {
        block(&mut renderer);
    }
    assert_eq!(offs(&log), [(start_of(1), note_off(5))]);
}

#[test]
fn a_node_that_used_its_whole_rate_releases_and_none_is_lost() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    let log = event_log();
    let full = Holds {
        rate: 4,
        releases: 3,
        notes: 4,
        ..ONE_NOTE
    };
    graph.add(key(1), sounding(full, 10)).unwrap();
    graph.add(key(2), sounding(full, 20)).unwrap();
    graph.add(key(3), RenderedRecorder(log.clone(), 0)).unwrap();
    graph.connect(event_wire(&graph, 1, 3)).unwrap();
    graph.connect(event_wire(&graph, 2, 3)).unwrap();
    graph.commit().unwrap();
    block(&mut renderer);
    let metrics = [1, 2].map(|n| graph.node_metrics(key(n)).unwrap().clone());
    graph.remove(key(1)).unwrap();
    graph.remove(key(2)).unwrap();
    graph.commit().unwrap();
    block(&mut renderer);
    let mut released: Vec<u32> = offs(&log).into_iter().map(|(_, word)| word).collect();
    released.sort_unstable();
    assert_eq!(released, [10, 11, 12, 20, 21, 22].map(note_off));
    assert_eq!(log.lock().unwrap().len(), 8 + 6);
    assert_eq!(metrics.map(|m| m.refused_events()), [0, 0]);
}

#[test]
fn a_node_added_with_a_removal_that_has_a_final_call_is_first_heard_a_block_later() {
    for (releases, first) in [(true, 2), (false, 1)] {
        let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
        if releases {
            graph.add(key(1), sounding(ONE_NOTE, 5)).unwrap();
        } else {
            graph.add(key(1), NegativeZero).unwrap();
        }
        let output = graph.add_output(key(10), ChannelMap::MONO).unwrap();
        graph.commit().unwrap();
        block(&mut renderer);
        graph.remove(key(1)).unwrap();
        graph.add(key(2), crate::nodes::FrameStamp).unwrap();
        let [port] = crate::rig::declaration_of(&graph, 2)
            .audio_outputs()
            .indices()
            .unwrap();
        graph
            .connect(Wire::audio(Port::new(key(2), port), output))
            .unwrap();
        graph.commit().unwrap();
        for n in 1..=2 {
            let heard = block(&mut renderer)[&10] != [0; BLOCK];
            assert_eq!(heard, n >= first, "block {n}, releases {releases}");
        }
    }
}

#[test]
fn an_idle_node_is_still_ended() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    let log = event_log();
    let idle = Holds {
        idle: true,
        ..ONE_NOTE
    };
    graph.add(key(1), sounding(idle, 5)).unwrap();
    graph.add(key(2), RenderedRecorder(log.clone(), 0)).unwrap();
    graph.connect(event_wire(&graph, 1, 2)).unwrap();
    graph.commit().unwrap();
    block(&mut renderer);
    block(&mut renderer);
    graph.remove(key(1)).unwrap();
    graph.commit().unwrap();
    block(&mut renderer);
    assert_eq!(offs(&log), [(start_of(2), note_off(5))]);
}

#[test]
fn a_plan_sent_right_after_a_final_block_waits_for_the_one_before_to_render() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    graph.add(key(1), sounding(ONE_NOTE, 5)).unwrap();
    graph.commit().unwrap();
    block(&mut renderer);
    let output = |graph: &mut tutti_graph::Graph<f64>, n| {
        graph.add_output(key(n), ChannelMap::MONO).unwrap();
    };
    graph.remove(key(1)).unwrap();
    output(&mut graph, 10);
    let second = graph.commit().unwrap().generation;
    // The last block of the first plan.
    assert_eq!(block(&mut renderer).len(), 0);
    output(&mut graph, 11);
    let third = graph.commit().unwrap().generation;
    let heard: Vec<u64> = block(&mut renderer).into_keys().collect();
    assert_eq!(heard, [10]);
    assert!(graph.is_running(second));
    assert!(!graph.is_running(third));
    let heard: Vec<u64> = block(&mut renderer).into_keys().collect();
    assert_eq!(heard, [10, 11]);
    assert!(graph.is_running(third));
}

/// The events and the audio of a removal of two nodes, through a sum, a compensated wire and an
/// audio output, over `workers` workers.
fn removal(workers: usize) -> (Vec<(u64, u32)>, Vec<Bits>) {
    let (mut graph, mut renderer, _log) = graph_f64(workers, BLOCK);
    let log = event_log();
    let full = Holds {
        rate: 4,
        releases: 3,
        notes: 4,
        ..ONE_NOTE
    };
    graph.add(key(1), sounding(full, 10)).unwrap();
    graph.add(key(2), sounding(full, 20)).unwrap();
    graph.add(key(3), EventLatency(5)).unwrap();
    graph.add(key(4), RenderedRecorder(log.clone(), 0)).unwrap();
    graph.connect(event_wire(&graph, 1, 4)).unwrap();
    graph.connect(event_wire(&graph, 2, 3)).unwrap();
    graph.connect(event_wire(&graph, 3, 4)).unwrap();
    let output = graph.add_output(key(10), ChannelMap::MONO).unwrap();
    for n in [1, 2] {
        let [port] = crate::rig::declaration_of(&graph, n)
            .audio_outputs()
            .indices()
            .unwrap();
        graph
            .connect(Wire::audio(Port::new(key(n), port), output))
            .unwrap();
    }
    graph.commit().unwrap();
    let mut audio = vec![render_bits(&mut renderer, BLOCK)];
    graph.remove(key(1)).unwrap();
    graph.remove(key(2)).unwrap();
    graph.commit().unwrap();
    audio.extend((0..3).map(|_| render_bits(&mut renderer, BLOCK)));
    let events = log.lock().unwrap().clone();
    (events, audio)
}

#[test]
fn a_final_block_is_the_same_on_one_thread_and_on_four() {
    let (events, audio) = removal(0);
    assert_eq!(offs_of(&events), 6);
    assert_eq!(removal(3), (events, audio));
}

fn offs_of(events: &[(u64, u32)]) -> usize {
    events
        .iter()
        .filter(|(_, word)| word & 0x00f0_0000 == 0x0080_0000)
        .count()
}

#[test]
fn a_panic_in_the_final_call_silences_the_node_and_the_next_plan_renders() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    let panics = Holds {
        panics: true,
        ..ONE_NOTE
    };
    graph.add(key(1), sounding(panics, 5)).unwrap();
    let output = graph.add_output(key(10), ChannelMap::MONO).unwrap();
    let [port] = crate::rig::declaration_of(&graph, 1)
        .audio_outputs()
        .indices()
        .unwrap();
    graph
        .connect(Wire::audio(Port::new(key(1), port), output))
        .unwrap();
    graph.commit().unwrap();
    assert_eq!(block(&mut renderer)[&10], [1f64.to_bits(); BLOCK]);
    let metrics = graph.node_metrics(key(1)).unwrap().clone();
    graph.remove(key(1)).unwrap();
    let removal = graph.commit().unwrap().generation;
    // The panic's message allocates, so this block is outside the gate.
    let last = render_bits(&mut renderer, BLOCK);
    assert_eq!(last[&10], [0; BLOCK]);
    assert!(metrics.has_panicked());
    assert_eq!(block(&mut renderer)[&10], [0; BLOCK]);
    assert!(graph.is_running(removal));
}

/// An event source of rate 1 that pushes at the last frame of its second block and the first frame
/// of its third.
struct TwoPushes;
struct TwoPushesProcessor(EventOutput, u32);
impl Node<f64> for TwoPushes {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.event_output(FixedRate::new(1).unwrap());
        Ok((declaration, Box::new(TwoPushesProcessor(out, 0))))
    }
}
impl Processor<f64> for TwoPushesProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let offset = match self.1 {
            1 => Some(io.block_frames().get() - 1),
            2 => Some(0),
            _ => None,
        };
        self.1 += 1;
        if let Some(offset) = offset {
            let _ = io.event_output(self.0).push(Timed {
                offset: Samples::new(offset),
                value: tagged_note_on(self.1),
            });
        }
    }
}

#[test]
fn a_rate_counts_the_events_of_a_final_block() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    let log = event_log();
    graph.add(key(1), sounding(ONE_NOTE, 5)).unwrap();
    graph.add(key(2), TwoPushes).unwrap();
    graph.add(key(3), RenderedRecorder(log.clone(), 0)).unwrap();
    graph.connect(event_wire(&graph, 2, 3)).unwrap();
    graph.commit().unwrap();
    block(&mut renderer);
    graph.remove(key(1)).unwrap();
    graph.commit().unwrap();
    block(&mut renderer);
    block(&mut renderer);
    assert_eq!(log.lock().unwrap().len(), 1);
    assert_eq!(graph.node_metrics(key(2)).unwrap().refused_events(), 1);
}
