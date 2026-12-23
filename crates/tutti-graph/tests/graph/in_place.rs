//! In-place ports: an `AudioInPlace` or `EventInPlace` port is one occupant of the arena that the node reads
//! and writes, an input another node still reads is copied first, and a render allocates nothing.

use crate::nodes::OncePerBlockSource;
use crate::nodes::{
    Calls, Counter, EventLatency, EventList, EventToAudio, Gain, Gated, IdleDelayEffect, IdleGain,
    IdleInPlaceGain, IdlePole, IdleSynth, InPlaceGain, KeepNotesFrom, LatencyDelay,
    PassThroughPort, PatternedEventSource, Recorder, Transpose, event_log, note_on_word,
};
use crate::rig::{Bits, audio_wire, event_wire, graph_f64, key, render_bits};
use assert_no_alloc::assert_no_alloc;
use tutti_graph::{ChannelMap, Graph, Node, Renderer, Samples};

/// A graph over `f64` whose nodes and outputs are named by number.
struct Rig {
    graph: Graph<f64>,
    renderer: Renderer<f64>,
}

impl Rig {
    fn new(workers: usize, max_block: usize) -> Self {
        let (graph, renderer, _log) = graph_f64(workers, max_block);
        Self { graph, renderer }
    }

    fn add(&mut self, number: u64, node: impl Node<f64> + 'static) {
        self.graph.add(key(number), node).unwrap();
    }

    fn add_output(&mut self, number: u64) {
        self.graph
            .add_output(key(number), ChannelMap::MONO)
            .unwrap();
    }

    /// A wire from the audio of node `from` to the graph output, in-place port or input of `to`.
    fn wire(&mut self, from: u64, to: u64) {
        let wire = audio_wire(&self.graph, from, to);
        self.graph.connect(wire).unwrap();
    }

    /// A wire from the events of node `from` to the events of node `to`.
    fn event_wire(&mut self, from: u64, to: u64) {
        let wire = event_wire(&self.graph, from, to);
        self.graph.connect(wire).unwrap();
    }

    fn commit(&mut self) {
        self.graph.commit().unwrap();
    }

    fn render(&mut self, frames: usize) -> Bits {
        render_bits(&mut self.renderer, frames)
    }

    /// Renders one block on the calling thread, which no allocation or free may touch.
    fn render_without_allocating(&mut self, frames: usize) {
        assert_no_alloc(|| self.renderer.render(Samples::new(frames), |_, _, _| {}));
    }
}

/// The bits of `scale * (first_frame + i + 1)` for `i` in `0..frames`.
fn ramp(scale: f64, first_frame: u64, frames: usize) -> Vec<u64> {
    (0..frames as u64)
        .map(|i| (scale * (first_frame + i + 1) as f64).to_bits())
        .collect()
}

#[test]
fn an_audio_in_place_gain_gives_the_same_bits_with_its_input_consumed_and_with_a_copy_of_it() {
    for workers in [0usize, 3] {
        let mut consumed = Rig::new(workers, 64);
        consumed.add(1, Counter(1.0));
        consumed.add(2, InPlaceGain(0.5));
        consumed.add_output(10);
        consumed.wire(1, 2);
        consumed.wire(2, 10);
        consumed.commit();

        // A second reader of the counter's value: the gain's input is still needed, so it gets a copy.
        let mut copied = Rig::new(workers, 64);
        copied.add(1, Counter(1.0));
        copied.add(2, InPlaceGain(0.5));
        copied.add(3, Gain(2.0));
        copied.add_output(10);
        copied.add_output(11);
        copied.wire(1, 2);
        copied.wire(2, 10);
        copied.wire(1, 3);
        copied.wire(3, 11);
        copied.commit();

        let mut frame = 0u64;
        for frames in [64usize, 17, 1, 64, 33] {
            let a = consumed.render(frames);
            let b = copied.render(frames);
            let want = ramp(0.5, frame, frames);
            assert_eq!(a[&10], want, "{workers} workers, consumed");
            assert_eq!(b[&10], want, "{workers} workers, copied");
            assert_eq!(
                b[&11],
                ramp(2.0, frame, frames),
                "{workers} workers: the other reader still sees the input"
            );
            frame += frames as u64;
        }
    }
}

/// An event list of three notes.
fn three_notes() -> Vec<(usize, u32)> {
    vec![
        (0, note_on_word(60, 100)),
        (5, note_on_word(40, 90)),
        (9, note_on_word(72, 80)),
    ]
}

#[test]
fn an_event_in_place_transposer_gives_the_same_events_with_its_input_consumed_and_with_a_copy_of_it()
 {
    let render_all = |extra_reader: bool| {
        let mut rig = Rig::new(0, 32);
        let seen = event_log();
        let other = event_log();
        rig.add(1, EventList(three_notes()));
        rig.add(2, Transpose(12));
        rig.add(3, Recorder(seen.clone()));
        rig.event_wire(1, 2);
        rig.event_wire(2, 3);
        if extra_reader {
            rig.add(4, Recorder(other.clone()));
            rig.event_wire(1, 4);
        }
        rig.commit();
        for _ in 0..3 {
            rig.render(32);
        }
        let seen = seen.lock().unwrap().clone();
        let other = other.lock().unwrap().clone();
        (seen, other)
    };
    let (a, _) = render_all(false);
    let (b, other) = render_all(true);
    assert_eq!(a, b);
    // The transposed notes, at the offsets of the originals, in each of the three blocks.
    let want: Vec<(u64, u32)> = (0..3u64)
        .flat_map(|block| {
            [(0, 72u32, 100u32), (5, 52, 90), (9, 84, 80)]
                .map(|(offset, n, v)| (32 * block + offset, note_on_word(n, v)))
        })
        .collect();
    assert_eq!(a, want);
    // The reader that shares the source sees the events as they were.
    let original: Vec<(u64, u32)> = (0..3u64)
        .flat_map(|block| {
            [(0, 60u32, 100u32), (5, 40, 90), (9, 72, 80)]
                .map(|(offset, n, v)| (32 * block + offset, note_on_word(n, v)))
        })
        .collect();
    assert_eq!(other, original);
}

#[test]
fn a_filter_keeps_the_exact_events_and_a_filter_then_a_transposer_chain_in_one_occupant() {
    let mut rig = Rig::new(0, 32);
    let seen = event_log();
    rig.add(1, EventList(three_notes()));
    rig.add(2, KeepNotesFrom(50));
    rig.add(3, Transpose(12));
    rig.add(4, Recorder(seen.clone()));
    rig.event_wire(1, 2);
    rig.event_wire(2, 3);
    rig.event_wire(3, 4);
    rig.commit();
    rig.render(32);
    rig.render(32);
    let want = vec![
        (0, note_on_word(72, 100)),
        (9, note_on_word(84, 80)),
        (32, note_on_word(72, 100)),
        (41, note_on_word(84, 80)),
    ];
    assert_eq!(*seen.lock().unwrap(), want);
}

#[test]
fn a_chain_of_ten_audio_in_place_gains_multiplies_by_each_gain_at_any_participant_count() {
    for workers in [0usize, 3] {
        let mut rig = Rig::new(workers, 128);
        rig.add(1, Counter(1.0));
        for n in 2..=11 {
            rig.add(n, InPlaceGain(2.0));
        }
        rig.add_output(100);
        for n in 1..11 {
            rig.wire(n, n + 1);
        }
        rig.wire(11, 100);
        rig.commit();
        let mut frame = 0u64;
        for frames in [128usize, 31, 128] {
            let got = rig.render(frames);
            assert_eq!(got[&100], ramp(1024.0, frame, frames), "{workers} workers");
            frame += frames as u64;
        }
    }
}

#[test]
fn a_silent_input_is_zero_filled_in_the_occupant_and_never_read_stale() {
    let mut rig = Rig::new(0, 32);
    // Sound in the blocks whose bit is set: 1, 0, 1, 0, ...
    rig.add(
        1,
        Gated {
            scale: 1.0,
            pattern: 0b0101,
            calls: Calls::new(),
        },
    );
    rig.add(2, InPlaceGain(3.0));
    rig.add_output(10);
    rig.wire(1, 2);
    rig.wire(2, 10);
    rig.commit();
    for block in 0..4u64 {
        let got = rig.render(32);
        if block % 2 == 0 {
            assert_eq!(got[&10], ramp(3.0, block * 32, 32), "block {block}");
        } else {
            // The occupant had the sound block before; the node sees zeros, not what was left.
            assert_eq!(got[&10], vec![0u64; 32], "block {block}");
        }
    }
}

#[test]
fn an_unwired_audio_in_place_input_reads_silence_and_the_node_that_idles_is_skipped() {
    let calls = Calls::new();
    let mut rig = Rig::new(0, 32);
    rig.add(
        1,
        IdleInPlaceGain {
            gain: 2.0,
            calls: calls.clone(),
        },
    );
    rig.add_output(10);
    rig.wire(1, 10);
    rig.commit();
    for _ in 0..4 {
        assert_eq!(rig.render(32)[&10], vec![0u64; 32]);
    }
    assert_eq!(calls.get(), 1);
}

#[test]
fn event_values_that_are_not_live_together_pass_through_a_chain_unchanged() {
    let mut rig = Rig::new(0, 32);
    let seen = event_log();
    rig.add(1, EventList(three_notes()));
    rig.add(2, EventLatency(0));
    rig.add(3, EventLatency(0));
    rig.add(4, Recorder(seen.clone()));
    rig.event_wire(1, 2);
    rig.event_wire(2, 3);
    rig.event_wire(3, 4);
    rig.commit();
    for _ in 0..2 {
        rig.render(32);
    }
    let want: Vec<(u64, u32)> = (0..2u64)
        .flat_map(|b| {
            three_notes()
                .into_iter()
                .map(move |(offset, word)| (32 * b + offset as u64, word))
        })
        .collect();
    assert_eq!(*seen.lock().unwrap(), want);
}

#[test]
fn an_event_delay_is_exact() {
    let mut rig = Rig::new(0, 32);
    let seen = event_log();
    rig.add(1, EventList(vec![(3, 0x2090_0001), (20, 0x2090_0002)]));
    rig.add(2, EventLatency(40));
    rig.add(3, Recorder(seen.clone()));
    // An audio path of 40 frames aligns the graph to 40, so the recorder's frames are the render's.
    rig.add(4, Counter(1.0));
    rig.add(5, LatencyDelay(40));
    rig.add_output(10);
    rig.wire(4, 5);
    rig.wire(5, 10);
    // The recorder hears the source directly and through the latency node.
    rig.event_wire(1, 3);
    rig.event_wire(1, 2);
    rig.event_wire(2, 3);
    rig.commit();
    for _ in 0..4 {
        rig.render(32);
    }
    // Each event of block `b` is heard 40 frames later, twice: from the delay, then from the latency
    // node. Events due after the last block have not come out yet.
    let mut want = Vec::new();
    for b in 0..4u64 {
        for (offset, word) in [(3u64, 0x2090_0001u32), (20, 0x2090_0002)] {
            for frame in [32 * b + offset + 40; 2] {
                if frame < 128 {
                    want.push((frame, word));
                }
            }
        }
    }
    want.sort_by_key(|&(frame, _)| frame);
    let mut got = seen.lock().unwrap().clone();
    got.sort_by_key(|&(frame, _)| frame);
    assert_eq!(got, want);
}

#[test]
fn events_merged_into_an_in_place_port_all_arrive_with_the_input_consumed_or_copied() {
    let six = |base: u32| -> Vec<(usize, u32)> {
        (0..6)
            .map(|i| (i * 2, 0x2090_0000 + base + i as u32))
            .collect()
    };
    let merged: Vec<(u64, u32)> = {
        let mut all: Vec<(u64, u32)> = Vec::new();
        for base in [0x100, 0x200] {
            all.extend(six(base).into_iter().map(|(o, w)| (o as u64, w)));
        }
        all.sort_by_key(|&(offset, _)| offset);
        all
    };
    // The sum of the two lists is the in-place port's input and is consumed: all 12 events pass.
    let seen = event_log();
    let mut rig = Rig::new(0, 32);
    rig.add(1, EventList(six(0x100)));
    rig.add(2, EventList(six(0x200)));
    rig.add(3, PassThroughPort);
    rig.add(4, Recorder(seen.clone()));
    rig.event_wire(1, 3);
    rig.event_wire(2, 3);
    rig.event_wire(3, 4);
    rig.commit();
    rig.render(32);
    rig.render(32);
    let want: Vec<(u64, u32)> = merged
        .iter()
        .copied()
        .chain(merged.iter().map(|&(o, w)| (o + 32, w)))
        .collect();
    assert_eq!(*seen.lock().unwrap(), want);

    // A list that another recorder reads too is copied for the in-place port: the six events pass
    // through the copy and reach the other reader.
    let (through, direct) = (event_log(), event_log());
    let mut rig = Rig::new(0, 32);
    rig.add(1, EventList(six(0x100)));
    rig.add(3, PassThroughPort);
    rig.add(4, Recorder(through.clone()));
    rig.add(5, Recorder(direct.clone()));
    rig.event_wire(1, 3);
    rig.event_wire(3, 4);
    rig.event_wire(1, 5);
    rig.commit();
    rig.render(32);
    let one: Vec<(u64, u32)> = six(0x100).into_iter().map(|(o, w)| (o as u64, w)).collect();
    assert_eq!(*through.lock().unwrap(), one);
    assert_eq!(*direct.lock().unwrap(), one);
    assert_eq!(rig.graph.node_metrics(key(3)).unwrap().refused_events(), 0);
}

#[test]
fn a_render_allocates_nothing_with_in_place_ports_event_sums_delays_and_skipping_even_across_an_adoption()
 {
    let mut rig = Rig::new(0, 128);
    let seen = event_log();
    // An in-place gain, a plain gain (so the in-place port gets a copy) and a latency on one counter.
    rig.add(1, Counter(1.0));
    rig.add(2, InPlaceGain(0.5));
    rig.add(3, Gain(2.0));
    rig.add(4, LatencyDelay(40));
    rig.add_output(100);
    rig.add_output(101);
    rig.wire(1, 2);
    rig.wire(1, 3);
    rig.wire(1, 4);
    rig.wire(2, 100);
    rig.wire(3, 101);
    rig.wire(4, 101);
    // Two event sources merge into a transposer, then a filter, then the recorder, which also hears an event delay.
    rig.add(
        5,
        EventList(vec![(1, note_on_word(60, 90)), (30, note_on_word(70, 80))]),
    );
    rig.add(6, EventList(vec![(30, note_on_word(50, 70))]));
    rig.add(7, Transpose(12));
    rig.add(8, KeepNotesFrom(60));
    rig.add(9, Recorder(seen.clone()));
    rig.add(10, EventLatency(20));
    rig.event_wire(5, 7);
    rig.event_wire(6, 7);
    rig.event_wire(7, 8);
    rig.event_wire(8, 9);
    rig.event_wire(5, 10);
    rig.event_wire(10, 9);
    // Events become audio through an event delay, beside an audio delay.
    rig.add(201, Counter(1.0));
    rig.add(202, Gain(2.0));
    rig.add(203, LatencyDelay(100));
    rig.add(206, OncePerBlockSource(2));
    rig.add(207, EventLatency(30));
    rig.add(208, EventToAudio);
    rig.add_output(204);
    rig.add_output(205);
    rig.wire(201, 202);
    rig.wire(201, 203);
    rig.wire(202, 204);
    rig.wire(203, 204);
    rig.wire(208, 205);
    rig.event_wire(206, 207);
    rig.event_wire(206, 208);
    rig.event_wire(207, 208);
    // A gated source feeds a delay (a delay ring) and a chain of nodes that idle; an event source wakes a synth.
    rig.add(
        301,
        Gated {
            scale: 1.0,
            pattern: 0b0011_0000_0011,
            calls: Calls::new(),
        },
    );
    rig.add(
        302,
        IdleGain {
            gain: 2.0,
            work: 0,
            calls: Calls::new(),
            early_out: true,
            reports_idle: true,
        },
    );
    rig.add(
        303,
        IdlePole {
            a: 0.0625,
            b: 0.5,
            calls: Calls::new(),
            reports_idle: true,
        },
    );
    rig.add(
        304,
        IdleDelayEffect {
            len: 90,
            calls: Calls::new(),
            reports_idle: true,
        },
    );
    rig.add(305, LatencyDelay(100));
    rig.add(
        306,
        PatternedEventSource {
            pattern: 0b100_0100,
            offset: 3,
            calls: Calls::new(),
        },
    );
    rig.add(
        307,
        IdleSynth {
            calls: Calls::new(),
            reports_idle: true,
        },
    );
    rig.add_output(310);
    rig.add_output(311);
    rig.wire(301, 302);
    rig.wire(302, 303);
    rig.wire(303, 304);
    rig.wire(304, 310);
    rig.wire(301, 305);
    rig.wire(305, 311);
    rig.wire(307, 310);
    rig.wire(301, 310);
    rig.event_wire(306, 307);
    rig.commit();
    for frames in [64usize, 64, 17, 1, 128, 64, 64, 48]
        .into_iter()
        .cycle()
        .take(40)
    {
        rig.render_without_allocating(frames);
    }
    // An edit makes an instance that adopts the arenas of the old one: the block that adopts it allocates nothing.
    rig.add(11, Gain(3.0));
    rig.add_output(102);
    rig.wire(1, 11);
    rig.wire(11, 102);
    rig.add(209, Gain(3.0));
    rig.add_output(210);
    rig.wire(201, 209);
    rig.wire(209, 210);
    rig.commit();
    for frames in [64usize, 48, 128, 1] {
        rig.render_without_allocating(frames);
    }
    rig.graph.reclaim();
    assert!(!seen.lock().unwrap().is_empty());
    // The skipping was active.
    assert!(rig.graph.metrics().skipped_calls() > 0);
}
