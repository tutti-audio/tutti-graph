//! A publisher with a real graph: where a command that waits lands when a commit changes the
//! latency, also while the renderer spends a block on the last calls of a removed node.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use arc_lend::Publisher;

use tutti_graph::{
    AudioInput, AudioOutput, ChannelMap, Commit, Declaration, EventOutput, Graph, Io, Latency,
    Node, NodeKey, PrepareContext, PrepareError, Processor, Renderer,
};
use tutti_graph_node::tutti_rt_seqlock::Generation;
use tutti_graph_transport::{SyncedTransport, TransportPublisher, TransportSource};
use tutti_music::MeterMap;
use tutti_rt_metrics::shared_counter;
use tutti_tempo::TempoMap;
use tutti_timeline::{At, Command, Machine, PlayState, Revision, StopMode, Transport};
use tutti_units::{Beat, Bpm, Frame, SampleRate, Samples};

const BLOCK: usize = 512;

/// The first frame a follower computed at which the song played, and the beat there, as bits.
struct FirstPlayingFrame {
    frame: AtomicU64,
    beat: AtomicU64,
}

/// Reads the transport at the start of each block it computes.
struct Follower(Option<SyncedTransport>, Arc<FirstPlayingFrame>);
struct FollowerProcessor(SyncedTransport, Arc<FirstPlayingFrame>, AudioOutput);

impl Node<f32> for Follower {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let output = declaration.audio_output(ChannelMap::MONO);
        let transport = self.0.take().expect("prepared once");
        let processor = FollowerProcessor(transport, Arc::clone(&self.1), output);
        Ok((declaration, Box::new(processor)))
    }
}

impl Processor<f32> for FollowerProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let first = io.output_frame();
        let block = first..first + io.block_frames();
        self.0.read(block, |transport| {
            let position = transport
                .expect("the graph's rate")
                .at(first)
                .position_at(first);
            let is_first = self.1.frame.load(Ordering::Relaxed) == u64::MAX;
            if is_first && matches!(position.state, PlayState::Playing) {
                let beat = position.beat.get().to_bits();
                self.1.beat.store(beat, Ordering::Relaxed);
                self.1.frame.store(first.get(), Ordering::Relaxed);
            }
        });
        io.audio_output(self.2).plane_mut(0).fill(0.0);
    }
}

/// Passes nothing on, and says it delays by so many frames.
struct NodeWithLatency(usize);
struct NodeWithLatencyProcessor(AudioOutput);

impl Node<f32> for NodeWithLatency {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let _input: AudioInput = declaration.audio_input(ChannelMap::MONO);
        let output = declaration.audio_output(ChannelMap::MONO);
        declaration.set_latency(Latency::new(Samples::new(self.0)).expect("a small latency"));
        Ok((declaration, Box::new(NodeWithLatencyProcessor(output))))
    }
}

impl Processor<f32> for NodeWithLatencyProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.audio_output(self.0).plane_mut(0).fill(0.0);
    }
}

/// A node with a last call, so the renderer spends a block on it once it is removed.
struct NodeWithLastCall;
struct NodeWithLastCallProcessor;

impl Node<f32> for NodeWithLastCall {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let _events: EventOutput =
            declaration.event_output(tutti_graph::FixedRate::new(1).unwrap());
        declaration.set_final_call(tutti_graph::FixedRate::new(1).unwrap());
        Ok((declaration, Box::new(NodeWithLastCallProcessor)))
    }
}

impl Processor<f32> for NodeWithLastCallProcessor {
    fn process(&mut self, _: &mut Io<'_, '_, f32>) {}
}

fn render(renderer: &mut Renderer<f32>) {
    renderer.render(Samples::new(BLOCK), |_, _, _| {});
}

/// A Play waits, and a commit brings a node that computes 600 frames ahead. The node computes the
/// first frame of the song. With `after_a_last_call`, the commit before removed a node whose last
/// call the renderer has just spent a block on, so it takes the new graph one block later. With
/// `with_a_last_call`, the commit itself removes such a node, so the block the renderer takes it in
/// is still the old graph's.
fn starts_at_its_first_frame(after_a_last_call: bool, with_a_last_call: bool) {
    const AHEAD: usize = 600;
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let block = Samples::new(BLOCK);
    let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    let mut publisher = TransportPublisher::new(start);
    let mut parts = Graph::<f32>::builder()
        .workers(0)
        .sample_rate(SampleRate::HZ_48000)
        .max_block(tutti_graph::MaxBlock::new(block).unwrap())
        .build()
        .unwrap();
    let graph = &mut parts.graph;
    let renderer = &mut parts.renderer;
    let speaker = NodeKey::new(9);
    graph.add_output(speaker, ChannelMap::MONO).unwrap();
    let (before, within) = (NodeKey::new(1), NodeKey::new(4));
    graph.add(before, NodeWithLastCall).unwrap();
    graph.add(within, NodeWithLastCall).unwrap();
    graph.commit().unwrap();
    render(renderer);
    if after_a_last_call {
        graph.remove(before).unwrap();
        graph.commit().unwrap();
        render(renderer);
    }

    let metrics = graph.metrics().clone();
    let reachable = || Frame::new(metrics.frames_rendered());
    let play = Command::Play { at: At::NextBlock };
    publisher.command(play, reachable()).unwrap();

    let heard = Arc::new(FirstPlayingFrame {
        frame: AtomicU64::new(u64::MAX),
        beat: AtomicU64::new(0),
    });
    let (counter, _losses) = shared_counter();
    let mut collector = arc_lend::Collector::new();
    let config = tutti_graph::RenderConfig::default();
    let mut cx = tutti_graph_node::PrepareContext::new(&config, &mut collector);
    let transport = SyncedTransport::new(&publisher, counter, &mut cx).unwrap();
    let follower = NodeKey::new(2);
    let latency_node = NodeKey::new(3);
    let follower_node = Follower(Some(transport), Arc::clone(&heard));
    graph.add(follower, follower_node).unwrap();
    graph.add(latency_node, NodeWithLatency(AHEAD)).unwrap();
    graph.connect_audio(follower, latency_node).unwrap();
    graph.connect_audio(latency_node, speaker).unwrap();
    if with_a_last_call {
        graph.remove(within).unwrap();
    }
    let latency = graph.topology().timing().alignment().get();
    assert_eq!(latency, Samples::new(AHEAD));
    publisher
        .change_latency(latency, reachable, || graph.commit())
        .unwrap();
    for _ in 0..6 {
        render(renderer);
    }

    let frame = heard.frame.load(Ordering::Relaxed);
    assert_ne!(frame, u64::MAX, "the song plays");
    let beat = Beat::new(f64::from_bits(heard.beat.load(Ordering::Relaxed)));
    assert_eq!(
        beat,
        Beat::ZERO,
        "the first frame heard of the song, {frame}, is its first"
    );
}

#[test]
fn a_waiting_play_starts_whole_behind_a_new_latency() {
    starts_at_its_first_frame(false, false);
}

#[test]
fn a_waiting_play_starts_whole_after_a_removed_node_had_its_last_call() {
    starts_at_its_first_frame(true, false);
}

#[test]
fn a_waiting_play_starts_whole_when_the_commit_removes_a_node_with_a_last_call() {
    starts_at_its_first_frame(false, true);
}

#[test]
fn a_waiting_play_starts_whole_when_both_commits_remove_a_node_with_a_last_call() {
    starts_at_its_first_frame(true, true);
}

/// A patch keeps the latency at `latency`: it takes a follower out and puts another in its place,
/// and Play is given right after. The new follower computes the first frame of the song. The flags
/// are as for `starts_at_its_first_frame`.
fn a_play_after_a_patch_starts_whole(
    latency: usize,
    after_a_last_call: bool,
    with_a_last_call: bool,
) {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let block = Samples::new(BLOCK);
    let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    let mut publisher = TransportPublisher::new(start);
    let mut parts = Graph::<f32>::builder()
        .workers(0)
        .sample_rate(SampleRate::HZ_48000)
        .max_block(tutti_graph::MaxBlock::new(block).unwrap())
        .build()
        .unwrap();
    let graph = &mut parts.graph;
    let renderer = &mut parts.renderer;
    let mut collector = arc_lend::Collector::new();
    let config = tutti_graph::RenderConfig::default();
    let mut cx = tutti_graph_node::PrepareContext::new(&config, &mut collector);
    let mut follower = |publisher: &TransportPublisher| {
        let (counter, _losses) = shared_counter();
        let transport = SyncedTransport::new(publisher, counter, &mut cx).unwrap();
        let heard = Arc::new(FirstPlayingFrame {
            frame: AtomicU64::new(u64::MAX),
            beat: AtomicU64::new(0),
        });
        (Follower(Some(transport), Arc::clone(&heard)), heard)
    };

    let speaker = NodeKey::new(9);
    graph.add_output(speaker, ChannelMap::MONO).unwrap();
    let (before, within) = (NodeKey::new(1), NodeKey::new(4));
    graph.add(before, NodeWithLastCall).unwrap();
    graph.add(within, NodeWithLastCall).unwrap();
    let (old, new, latency_node) = (NodeKey::new(2), NodeKey::new(5), NodeKey::new(3));
    graph.add(old, follower(&publisher).0).unwrap();
    // What the followers feed, so that each computes `latency` frames ahead.
    let sink = if latency == 0 {
        speaker
    } else {
        graph.add(latency_node, NodeWithLatency(latency)).unwrap();
        graph.connect_audio(latency_node, speaker).unwrap();
        latency_node
    };
    graph.connect_audio(old, sink).unwrap();
    let metrics = graph.metrics().clone();
    let reachable = || Frame::new(metrics.frames_rendered());
    publisher
        .change_latency(Samples::new(latency), reachable, || graph.commit())
        .unwrap();
    for _ in 0..3 {
        render(renderer);
    }
    if after_a_last_call {
        graph.remove(before).unwrap();
        publisher
            .change_latency(Samples::new(latency), reachable, || graph.commit())
            .unwrap();
        render(renderer);
    }

    let (node, heard) = follower(&publisher);
    graph.remove(old).unwrap();
    graph.add(new, node).unwrap();
    graph.connect_audio(new, sink).unwrap();
    if with_a_last_call {
        graph.remove(within).unwrap();
    }
    publisher
        .change_latency(Samples::new(latency), reachable, || graph.commit())
        .unwrap();
    let play = Command::Play { at: At::NextBlock };
    publisher.command(play, reachable()).unwrap();
    for _ in 0..8 {
        render(renderer);
    }

    let frame = heard.frame.load(Ordering::Relaxed);
    assert_ne!(frame, u64::MAX, "the song plays");
    let beat = Beat::new(f64::from_bits(heard.beat.load(Ordering::Relaxed)));
    assert_eq!(
        beat,
        Beat::ZERO,
        "the first frame heard of the song, {frame}, is its first"
    );
}

#[test]
fn a_play_after_a_patch_at_no_latency_starts_whole() {
    for (after, with) in [(false, false), (true, false), (false, true), (true, true)] {
        println!("after a last call: {after}, with one: {with}");
        a_play_after_a_patch_starts_whole(0, after, with);
    }
}

#[test]
fn a_play_after_a_patch_at_a_constant_latency_starts_whole() {
    for (after, with) in [(false, false), (true, false), (false, true), (true, true)] {
        println!("after a last call: {after}, with one: {with}");
        a_play_after_a_patch_starts_whole(600, after, with);
    }
}

/// The graph of 300 frames of latency is being taken, in a block that is still the old one's, when
/// one of none is committed: all three latencies may run, and each counts until it cannot.
#[test]
fn a_commit_while_a_graph_is_being_taken_counts_each_graph_that_may_run() {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let block = Samples::new(BLOCK);
    let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    let mut parts = Graph::<f32>::builder()
        .workers(0)
        .sample_rate(SampleRate::HZ_48000)
        .max_block(tutti_graph::MaxBlock::new(block).unwrap())
        .build()
        .unwrap();
    let graph = &mut parts.graph;
    let renderer = &mut parts.renderer;
    let mut publisher = TransportPublisher::with_graph(start, graph.running_reader());
    let metrics = graph.metrics().clone();
    let reachable = || Frame::new(metrics.frames_rendered());
    let (speaker, last_call) = (NodeKey::new(9), NodeKey::new(1));
    let (long, middle) = (NodeKey::new(2), NodeKey::new(3));
    graph.add_output(speaker, ChannelMap::MONO).unwrap();
    graph.add(last_call, NodeWithLastCall).unwrap();
    graph.add(long, NodeWithLatency(600)).unwrap();
    graph.connect_audio(long, speaker).unwrap();
    let mut commit = |graph: &mut Graph<f32>| {
        let latency = graph.topology().timing().alignment().get();
        publisher
            .change_latency(latency, reachable, || graph.commit())
            .unwrap()
    };
    let first = commit(graph);
    render(renderer);

    graph.remove(long).unwrap();
    graph.remove(last_call).unwrap();
    graph.add(middle, NodeWithLatency(300)).unwrap();
    graph.connect_audio(middle, speaker).unwrap();
    commit(graph);
    // The last block of the first graph: the second is taken and not yet seen to run.
    render(renderer);
    assert_eq!(graph.running().generation, first.generation);
    graph.remove(middle).unwrap();
    let third = commit(graph);
    assert_eq!(third.replaced, None);

    assert_eq!(publisher.latency(), Samples::new(600));
    render(renderer);
    assert_eq!(publisher.latency(), Samples::new(300));
    render(renderer);
    assert_eq!(publisher.latency(), Samples::ZERO);
}

/// No latency runs, a graph of 600 frames is being taken and one of none waits: only the one in
/// between says how far ahead a node may compute.
#[test]
fn a_graph_being_taken_counts_between_two_of_lower_latency() {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let block = Samples::new(BLOCK);
    let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    let mut parts = Graph::<f32>::builder()
        .workers(0)
        .sample_rate(SampleRate::HZ_48000)
        .max_block(tutti_graph::MaxBlock::new(block).unwrap())
        .build()
        .unwrap();
    let graph = &mut parts.graph;
    let renderer = &mut parts.renderer;
    let mut publisher = TransportPublisher::with_graph(start, graph.running_reader());
    let metrics = graph.metrics().clone();
    let reachable = || Frame::new(metrics.frames_rendered());
    let (speaker, last_call, long) = (NodeKey::new(9), NodeKey::new(1), NodeKey::new(2));
    let mut commit = |graph: &mut Graph<f32>| {
        let latency = graph.topology().timing().alignment().get();
        publisher
            .change_latency(latency, reachable, || graph.commit())
            .unwrap()
    };
    graph.add_output(speaker, ChannelMap::MONO).unwrap();
    graph.add(last_call, NodeWithLastCall).unwrap();
    let first = commit(graph);
    render(renderer);

    graph.remove(last_call).unwrap();
    graph.add(long, NodeWithLatency(600)).unwrap();
    graph.connect_audio(long, speaker).unwrap();
    commit(graph);
    // The last block of the first graph: the second is taken and not yet seen to run.
    render(renderer);
    assert_eq!(graph.running().generation, first.generation);
    graph.remove(long).unwrap();
    let third = commit(graph);
    assert_eq!(third.replaced, None);
    assert_eq!(publisher.latency(), Samples::new(600));
}

/// The output frame of each call of a node, and the first frame of it on which the song played.
type Calls = Arc<Mutex<Vec<(u64, Option<u64>)>>>;

/// Notes its calls.
struct NotingFollower(Option<SyncedTransport>, Calls);
struct NotingFollowerProcessor(SyncedTransport, Calls, AudioOutput);

impl Node<f32> for NotingFollower {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let output = declaration.audio_output(ChannelMap::MONO);
        let transport = self.0.take().expect("prepared once");
        let processor = NotingFollowerProcessor(transport, Arc::clone(&self.1), output);
        Ok((declaration, Box::new(processor)))
    }
}

impl Processor<f32> for NotingFollowerProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let first = io.output_frame();
        let end = first + io.block_frames();
        let playing = self.0.read(first..end, |transport| {
            let transport = transport.expect("the graph's rate");
            (first.get()..end.get()).find(|&frame| {
                let frame = Frame::new(frame);
                let state = transport.at(frame).position_at(frame).state;
                matches!(state, PlayState::Playing)
            })
        });
        self.1.lock().unwrap().push((first.get(), playing));
        io.audio_output(self.2).plane_mut(0).fill(0.0);
    }
}

/// A node that stays when the latency is lowered is asked again for the frames that it computed
/// ahead, and reads there what was given since.
#[test]
fn a_kept_node_is_asked_again_for_the_frames_it_computed_ahead_of_a_lower_latency() {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let block = Samples::new(BLOCK);
    let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    let mut machine = Machine::new(start);
    let publisher = Publisher::new(machine.transport().clone());
    let mut parts = Graph::<f32>::builder()
        .workers(0)
        .sample_rate(SampleRate::HZ_48000)
        .max_block(tutti_graph::MaxBlock::new(block).unwrap())
        .build()
        .unwrap();
    let graph = &mut parts.graph;
    let renderer = &mut parts.renderer;
    let mut collector = arc_lend::Collector::new();
    let config = tutti_graph::RenderConfig::default();
    let mut cx = tutti_graph_node::PrepareContext::new(&config, &mut collector);
    let (counter, _losses) = shared_counter();
    let transport = SyncedTransport::new(&publisher, counter, &mut cx).unwrap();
    let calls = Calls::default();
    let (speaker, follower, delay) = (NodeKey::new(9), NodeKey::new(1), NodeKey::new(2));
    graph.add_output(speaker, ChannelMap::MONO).unwrap();
    let node = NotingFollower(Some(transport), Arc::clone(&calls));
    graph.add(follower, node).unwrap();
    graph.add(delay, NodeWithLatency(1_000)).unwrap();
    graph.connect_audio(follower, delay).unwrap();
    graph.connect_audio(delay, speaker).unwrap();
    graph.commit().unwrap();
    for _ in 0..4 {
        render(renderer);
    }
    graph.remove(delay).unwrap();
    graph.connect_audio(follower, speaker).unwrap();
    graph.commit().unwrap();
    render(renderer);
    // Frame 2 900 was computed, stopped, ahead of a delay that is now gone.
    let at = At::Frame(Frame::new(2_900));
    machine.command(Command::Play { at }, Frame::ZERO).unwrap();
    publisher.publish(machine.transport().clone());
    render(renderer);

    let calls = calls.lock().unwrap();
    assert_eq!(calls[3], (2_536, None), "computed to 3 048");
    assert_eq!(calls[4..], [(2_048, None), (2_560, Some(2_900))]);
}

/// A publisher with a play waiting on frame 1000, and the number of that song.
fn publisher_with_a_play_waiting() -> (TransportPublisher, TransportSource, Option<Revision>) {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let block = Samples::new(BLOCK);
    let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    let mut publisher = TransportPublisher::new(start);
    let play = Command::Play {
        at: At::Frame(Frame::new(1_000)),
    };
    publisher.command(play, Frame::ZERO).unwrap();
    let source = publisher.source();
    let revision = source.current().revision();
    assert!(revision.is_some());
    (publisher, source, revision)
}

/// While a longer latency is committed, the nodes read a song with its waiting play cut off, which
/// has no number. A commit that fails gives them the whole song back under the number it had.
#[test]
fn a_refused_commit_gives_the_nodes_the_same_song_back() {
    let (mut publisher, source, before) = publisher_with_a_play_waiting();
    let mut during = before;
    let committed = publisher.change_latency(
        Samples::new(600),
        || Frame::ZERO,
        || {
            during = source.current().revision();
            Err::<Commit, ()>(())
        },
    );
    assert!(committed.is_err());
    assert_eq!(during, None);
    assert_eq!(source.current().revision(), before);
}

/// The frame of the play is rendered while the commit that fails runs, so the play comes later:
/// another song.
#[test]
fn a_refused_commit_that_moves_a_play_gives_the_song_a_new_number() {
    let (mut publisher, source, before) = publisher_with_a_play_waiting();
    let rendered = Cell::new(Frame::ZERO);
    let committed = publisher.change_latency(
        Samples::new(600),
        || rendered.get(),
        || {
            rendered.set(Frame::new(2_000));
            Err::<Commit, ()>(())
        },
    );
    assert!(committed.is_err());
    let after = source.current().revision();
    assert!(after.is_some() && after != before, "{after:?}");
}

/// A longer commit cuts the waiting commands off the nodes' song. Here the frames rendered while
/// it runs move them so that the machine's song compares equal to that cut, which has no number:
/// the nodes must get the machine's song all the same, whether the commit succeeds or not.
#[test]
fn a_longer_commit_leaves_the_nodes_the_song_the_machine_has_when_it_equals_the_cut() {
    for succeeds in [false, true] {
        let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
        let block = Samples::new(BLOCK);
        let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
        let mut publisher = TransportPublisher::new(start);
        let play = Command::Play { at: At::NextBar };
        publisher.command(play, Frame::ZERO).unwrap();
        let stop = Command::Stop {
            at: At::NextBlock,
            mode: StopMode::Pause,
        };
        publisher.command(stop, Frame::ZERO).unwrap();
        let source = publisher.source();
        let rendered = Cell::new(Frame::ZERO);
        let committed = publisher.change_latency(
            Samples::new(1_262),
            || rendered.get(),
            || {
                rendered.set(Frame::new(3_680));
                if succeeds {
                    Ok(Commit::new(Generation::new(1), None))
                } else {
                    Err(())
                }
            },
        );
        assert_eq!(committed.is_ok(), succeeds);
        let machine = publisher.transport().revision();
        assert!(machine.is_some());
        assert_eq!(source.current().revision(), machine, "succeeds: {succeeds}");
    }
}

/// A small generator of numbers that do not repeat soon (xorshift), so that a failure repeats.
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, end: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % end
    }
}

/// Whatever is given, taken back and committed, the nodes have the machine's number afterwards.
#[test]
fn the_nodes_have_the_machines_number_after_every_call() {
    let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    let block = Samples::new(BLOCK);
    let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    for seed in 1..=4_000_u64 {
        let mut numbers = Numbers(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut publisher = TransportPublisher::new(start.clone());
        let source = publisher.source();
        let rendered = Cell::new(0_u64);
        let now = || Frame::new(rendered.get());
        for call in 0..24 {
            let at = match numbers.below(3) {
                0 => At::NextBlock,
                1 => At::NextBar,
                _ => At::Frame(Frame::new(rendered.get() + numbers.below(8_000))),
            };
            match numbers.below(7) {
                0 => drop(publisher.command(Command::Play { at }, now())),
                1 => {
                    let mode = if numbers.below(2) == 0 {
                        StopMode::Pause
                    } else {
                        StopMode::Stop
                    };
                    drop(publisher.command(Command::Stop { at, mode }, now()));
                }
                2 => {
                    let to = Beat::new(numbers.below(16) as f64);
                    drop(publisher.command(Command::Seek { to, at }, now()));
                }
                3 => {
                    let mut asked = numbers.below(2);
                    drop(publisher.cancel_if(now(), |_, _| {
                        asked += 1;
                        asked.is_multiple_of(2)
                    }));
                }
                4 => {
                    rendered.set(rendered.get() + numbers.below(4_000));
                    publisher.advance(now());
                }
                _ => {
                    let latency = Samples::new(numbers.below(2_000) as usize);
                    let during = numbers.below(2) * numbers.below(6_000);
                    let succeeds = numbers.below(2) == 0;
                    let committed = publisher.change_latency(latency, now, || {
                        rendered.set(rendered.get() + during);
                        if succeeds {
                            Ok(Commit::new(Generation::new(call), None))
                        } else {
                            Err(())
                        }
                    });
                    assert_eq!(committed.is_ok(), succeeds);
                }
            }
            assert_eq!(
                source.current().revision(),
                publisher.transport().revision(),
                "seed {seed}, call {call}"
            );
        }
    }
}

/// Another machine put in through `update` has had as few changes as the one it replaces, and
/// still gives its song a number of its own, so the number says that the nodes have another song.
#[test]
fn another_machine_put_in_reaches_the_nodes_under_a_number_of_its_own() {
    let block = Samples::new(BLOCK);
    let song = |tempo| {
        let tempo = TempoMap::constant(Bpm::new(tempo).unwrap());
        Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block)
    };
    let mut publisher = TransportPublisher::new(song(120.0));
    let source = publisher.source();
    let before = source.current().revision();
    publisher.update(Frame::ZERO, |machine, _| {
        *machine = Machine::new(song(90.0))
    });
    assert_ne!(publisher.transport().revision(), before);
    assert_eq!(
        source.current().revision(),
        publisher.transport().revision()
    );
    assert!(*source.current() == *publisher.transport());
}
