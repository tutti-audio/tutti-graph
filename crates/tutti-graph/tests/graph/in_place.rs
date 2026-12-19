//! In-place ports: an `AudioMut` or `EventMut` port is one occupant of the arena that the node reads
//! and writes, an input another node still reads is copied first, and a render allocates nothing.

use crate::nodes::EventSource as EventSourceNode;
use crate::nodes::{
    AlwaysSilent, Calls, Counter, EventAt, EventLatency, EventList, EventToAudio, Gain, Gated,
    KeepFrom, LatencyDelay, MutGain, Narrow, Recorder, RestDelayFx, RestGain, RestMutGain,
    RestPole, RestSynth, Transpose, log, note,
};
use crate::rig::graph_f64;
use assert_no_alloc::assert_no_alloc;
use std::collections::BTreeMap;
use tutti_graph::{
    AudioInput, AudioSink, AudioSource, ChannelMap, Declaration, EventSink, EventSource, Graph,
    Node, NodeKey, Port, Renderer, Samples, Wire,
};

fn key(n: u64) -> NodeKey {
    NodeKey::new(n)
}

/// A graph over `f64` that remembers each node's declaration, so a wire is named by keys.
struct Rig {
    graph: Graph<f64>,
    renderer: Renderer<f64>,
    declarations: BTreeMap<u64, Declaration>,
    outputs: BTreeMap<u64, Port<AudioInput>>,
}

impl Rig {
    fn new(workers: usize, max_block: usize) -> Self {
        let (graph, renderer, _log) = graph_f64(workers, max_block);
        Self {
            graph,
            renderer,
            declarations: BTreeMap::new(),
            outputs: BTreeMap::new(),
        }
    }

    fn add(&mut self, n: u64, node: impl Node<f64> + 'static) {
        let declaration = self.graph.add(key(n), Box::new(node)).unwrap();
        self.declarations.insert(n, declaration);
    }

    fn output(&mut self, n: u64) {
        let port = self.graph.add_output(key(n), ChannelMap::MONO).unwrap();
        self.outputs.insert(n, port);
    }

    /// The audio port node `n` is read from: its in-place port, else its output.
    fn audio_source(&self, n: u64) -> Port<AudioSource> {
        let declaration = &self.declarations[&n];
        match declaration.audio_muts().indices::<1>() {
            Ok([port]) => Port::new(key(n), AudioSource::from(port)),
            Err(_) => {
                let [port] = declaration.audio_outputs().indices().unwrap();
                Port::new(key(n), AudioSource::from(port))
            }
        }
    }

    /// A wire from the audio of node `from` to the graph output, in-place port or input of `to`.
    fn wire(&mut self, from: u64, to: u64) {
        let source = self.audio_source(from);
        let wire = if let Some(&output) = self.outputs.get(&to) {
            Wire::audio(source, output)
        } else {
            let declaration = &self.declarations[&to];
            let sink = match declaration.audio_muts().indices::<1>() {
                Ok([port]) => AudioSink::from(port),
                Err(_) => {
                    let [port] = declaration.audio_inputs().indices().unwrap();
                    AudioSink::from(port)
                }
            };
            Wire::audio(source, Port::new(key(to), sink))
        };
        self.graph.connect(wire).unwrap();
    }

    /// A wire from the events of node `from` to the events of node `to`.
    fn event_wire(&mut self, from: u64, to: u64) {
        let source = &self.declarations[&from];
        let source = match source.event_muts().indices::<1>() {
            Ok([port]) => EventSource::from(port),
            Err(_) => {
                let [port] = source.event_outputs().indices().unwrap();
                EventSource::from(port)
            }
        };
        let sink = &self.declarations[&to];
        let sink = match sink.event_muts().indices::<1>() {
            Ok([port]) => EventSink::from(port),
            Err(_) => {
                let [port] = sink.event_inputs().indices().unwrap();
                EventSink::from(port)
            }
        };
        self.graph
            .connect(Wire::event(
                Port::new(key(from), source),
                Port::new(key(to), sink),
            ))
            .unwrap();
    }

    fn commit(&mut self) {
        self.graph.commit().unwrap();
    }

    /// The bits of every graph output over one block.
    fn render(&mut self, frames: usize) -> BTreeMap<u64, Vec<u64>> {
        let mut outputs = BTreeMap::new();
        self.renderer
            .render(Samples::new(frames), |_, output, planes| {
                outputs.insert(
                    output.get(),
                    planes.plane(0).iter().map(|x| x.to_bits()).collect(),
                );
            });
        outputs
    }

    /// Renders one block on the calling thread, which no allocation or free may touch.
    fn render_without_allocating(&mut self, frames: usize) {
        assert_no_alloc(|| self.renderer.render(Samples::new(frames), |_, _, _| {}));
    }
}

/// The bits of `scale * (at + i + 1)` for `i` in `0..frames`.
fn ramp(scale: f64, at: u64, frames: usize) -> Vec<u64> {
    (0..frames as u64)
        .map(|i| (scale * (at + i + 1) as f64).to_bits())
        .collect()
}

#[test]
fn an_audio_mut_gain_gives_the_same_bits_with_its_input_consumed_and_with_a_copy_of_it() {
    for workers in [0usize, 3] {
        let mut consumed = Rig::new(workers, 64);
        consumed.add(1, Counter(1.0));
        consumed.add(2, MutGain(0.5));
        consumed.output(10);
        consumed.wire(1, 2);
        consumed.wire(2, 10);
        consumed.commit();

        // A second reader of the counter's value: the gain's input is still needed, so it gets a copy.
        let mut copied = Rig::new(workers, 64);
        copied.add(1, Counter(1.0));
        copied.add(2, MutGain(0.5));
        copied.add(3, Gain(2.0));
        copied.output(10);
        copied.output(11);
        copied.wire(1, 2);
        copied.wire(2, 10);
        copied.wire(1, 3);
        copied.wire(3, 11);
        copied.commit();

        let mut at = 0u64;
        for frames in [64usize, 17, 1, 64, 33] {
            let a = consumed.render(frames);
            let b = copied.render(frames);
            let want = ramp(0.5, at, frames);
            assert_eq!(a[&10], want, "{workers} workers, consumed");
            assert_eq!(b[&10], want, "{workers} workers, copied");
            assert_eq!(
                b[&11],
                ramp(2.0, at, frames),
                "{workers} workers: the other reader still sees the input"
            );
            at += frames as u64;
        }
    }
}

/// An event list of three notes.
fn three_notes() -> Vec<(usize, u32)> {
    vec![(0, note(60, 100)), (5, note(40, 90)), (9, note(72, 80))]
}

#[test]
fn an_event_mut_transposer_gives_the_same_events_with_its_input_consumed_and_with_a_copy_of_it() {
    let render_all = |extra_reader: bool| {
        let mut rig = Rig::new(0, 32);
        let seen = log();
        let other = log();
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
                .map(|(offset, n, v)| (32 * block + offset, note(n, v)))
        })
        .collect();
    assert_eq!(a, want);
    // The reader that shares the source sees the events as they were.
    let original: Vec<(u64, u32)> = (0..3u64)
        .flat_map(|block| {
            [(0, 60u32, 100u32), (5, 40, 90), (9, 72, 80)]
                .map(|(offset, n, v)| (32 * block + offset, note(n, v)))
        })
        .collect();
    assert_eq!(other, original);
}

#[test]
fn a_filter_keeps_the_exact_events_and_a_filter_then_a_transposer_chain_in_one_occupant() {
    let mut rig = Rig::new(0, 32);
    let seen = log();
    rig.add(1, EventList(three_notes()));
    rig.add(2, KeepFrom(50));
    rig.add(3, Transpose(12));
    rig.add(4, Recorder(seen.clone()));
    rig.event_wire(1, 2);
    rig.event_wire(2, 3);
    rig.event_wire(3, 4);
    rig.commit();
    rig.render(32);
    rig.render(32);
    let want = vec![
        (0, note(72, 100)),
        (9, note(84, 80)),
        (32, note(72, 100)),
        (41, note(84, 80)),
    ];
    assert_eq!(*seen.lock().unwrap(), want);
}

#[test]
fn a_chain_of_ten_audio_mut_gains_multiplies_by_each_gain_at_any_participant_count() {
    for workers in [0usize, 3] {
        let mut rig = Rig::new(workers, 128);
        rig.add(1, Counter(1.0));
        for n in 2..=11 {
            rig.add(n, MutGain(2.0));
        }
        rig.output(100);
        for n in 1..11 {
            rig.wire(n, n + 1);
        }
        rig.wire(11, 100);
        rig.commit();
        let mut at = 0u64;
        for frames in [128usize, 31, 128] {
            let got = rig.render(frames);
            assert_eq!(got[&100], ramp(1024.0, at, frames), "{workers} workers");
            at += frames as u64;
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
    rig.add(2, MutGain(3.0));
    rig.output(10);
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
fn an_audio_mut_node_with_a_silent_input_that_reports_rest_is_skipped_and_its_output_is_silent() {
    let calls = Calls::new();
    let mut rig = Rig::new(0, 32);
    rig.add(1, AlwaysSilent(Calls::new()));
    rig.add(
        2,
        RestMutGain {
            g: 2.0,
            calls: calls.clone(),
        },
    );
    rig.output(10);
    rig.wire(1, 2);
    rig.wire(2, 10);
    rig.commit();
    for _ in 0..5 {
        assert_eq!(rig.render(32)[&10], vec![0u64; 32]);
    }
    // The first call reports rest; the next four are skipped.
    assert_eq!(calls.get(), 1);
    assert_eq!(rig.graph.metrics().skipped_calls(), 4);
}

#[test]
fn an_unwired_audio_mut_input_reads_silence_and_the_node_that_rests_is_skipped() {
    let calls = Calls::new();
    let mut rig = Rig::new(0, 32);
    rig.add(
        1,
        RestMutGain {
            g: 2.0,
            calls: calls.clone(),
        },
    );
    rig.output(10);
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
    let seen = log();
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
fn an_event_delay_tap_is_exact() {
    let mut rig = Rig::new(0, 32);
    let seen = log();
    rig.add(1, EventList(vec![(3, 0x2090_0001), (20, 0x2090_0002)]));
    rig.add(2, EventLatency(40));
    rig.add(3, Recorder(seen.clone()));
    // An audio path of 40 frames aligns the graph to 40, so the recorder's frames are the render's.
    rig.add(4, Counter(1.0));
    rig.add(5, LatencyDelay(40));
    rig.output(10);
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
    // Each event of block `b` is heard 40 frames later, twice: from the tap, then from the latency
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
    let seen = log();
    let mut rig = Rig::new(0, 32);
    rig.add(1, EventList(six(0x100)));
    rig.add(2, EventList(six(0x200)));
    rig.add(3, Narrow);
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
    let (through, direct) = (log(), log());
    let mut rig = Rig::new(0, 32);
    rig.add(1, EventList(six(0x100)));
    rig.add(3, Narrow);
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
fn a_render_with_in_place_ports_copies_event_sums_and_taps_allocates_nothing_across_an_adoption() {
    let mut rig = Rig::new(0, 64);
    let seen = log();
    rig.add(1, Counter(1.0));
    rig.add(2, MutGain(0.5));
    rig.add(3, Gain(2.0));
    rig.add(4, LatencyDelay(40));
    rig.add(5, EventList(vec![(1, note(60, 90)), (30, note(70, 80))]));
    rig.add(6, EventList(vec![(30, note(50, 70))]));
    rig.add(7, Transpose(12));
    rig.add(8, KeepFrom(60));
    rig.add(9, Recorder(seen.clone()));
    rig.add(10, EventLatency(20));
    rig.output(100);
    rig.output(101);
    // The counter feeds a gain in place, a plain gain (so the in-place port gets a copy) and a latency.
    rig.wire(1, 2);
    rig.wire(1, 3);
    rig.wire(1, 4);
    rig.wire(2, 100);
    rig.wire(3, 101);
    rig.wire(4, 101);
    // Two sources merge into a transposer, then a filter, then the recorder, which also hears a delay.
    rig.event_wire(5, 7);
    rig.event_wire(6, 7);
    rig.event_wire(7, 8);
    rig.event_wire(8, 9);
    rig.event_wire(5, 10);
    rig.event_wire(10, 9);
    rig.commit();
    for frames in [64usize, 64, 17, 1, 64, 64] {
        rig.render_without_allocating(frames);
    }
    // An edit makes an instance that adopts the arenas of the old one: the block that adopts it
    // allocates nothing.
    rig.add(11, Gain(3.0));
    rig.output(102);
    rig.wire(1, 11);
    rig.wire(11, 102);
    rig.commit();
    for _ in 0..4 {
        rig.render_without_allocating(64);
    }
    assert!(!seen.lock().unwrap().is_empty());
}

#[test]
fn a_render_allocates_nothing_even_across_an_adoption() {
    let mut rig = Rig::new(0, 128);
    rig.add(1, Counter(1.0));
    rig.add(2, Gain(2.0));
    rig.add(3, LatencyDelay(100));
    rig.add(6, EventSourceNode(2));
    rig.add(7, EventLatency(30));
    rig.add(8, EventToAudio);
    rig.output(4);
    rig.output(5);
    rig.wire(1, 2);
    rig.wire(1, 3);
    rig.wire(2, 4);
    rig.wire(3, 4);
    rig.wire(8, 5);
    rig.event_wire(6, 7);
    rig.event_wire(6, 8);
    rig.event_wire(7, 8);
    rig.commit();
    for _ in 0..4 {
        rig.render_without_allocating(64);
    }
    // A block that adopts a new instance (one more gain on the counter) allocates nothing either.
    rig.add(9, Gain(3.0));
    rig.output(10);
    rig.wire(1, 9);
    rig.wire(9, 10);
    rig.commit();
    for _ in 0..4 {
        rig.render_without_allocating(48);
    }
    rig.graph.collect();
}

#[test]
fn a_render_with_skipping_active_allocates_nothing() {
    let mut rig = Rig::new(0, 64);
    // A gated source feeds a tap (a delay ring) and a chain of rest-capable nodes; an event source wakes a synth.
    rig.add(
        1,
        Gated {
            scale: 1.0,
            pattern: 0b0011_0000_0011,
            calls: Calls::new(),
        },
    );
    rig.add(
        2,
        RestGain {
            g: 2.0,
            work: 0,
            calls: Calls::new(),
            early_out: true,
        },
    );
    rig.add(
        3,
        RestPole {
            a: 0.0625,
            b: 0.5,
            calls: Calls::new(),
        },
    );
    rig.add(
        4,
        RestDelayFx {
            len: 90,
            calls: Calls::new(),
        },
    );
    rig.add(5, LatencyDelay(100));
    rig.add(
        6,
        EventAt {
            pattern: 0b100_0100,
            offset: 3,
            calls: Calls::new(),
        },
    );
    rig.add(7, RestSynth(Calls::new()));
    rig.output(10);
    rig.output(11);
    rig.wire(1, 2);
    rig.wire(2, 3);
    rig.wire(3, 4);
    rig.wire(4, 10);
    // A delay line on the source: the tap to output 11.
    rig.wire(1, 5);
    rig.wire(5, 11);
    rig.wire(7, 10);
    rig.wire(1, 10);
    rig.event_wire(6, 7);
    rig.commit();
    for _ in 0..40 {
        rig.render_without_allocating(64);
    }
    // The skipping was active.
    assert!(rig.graph.metrics().skipped_calls() > 0);
}
