//! A commit that replaces one the renderer has not taken: the renderer goes from the plan it has to
//! the newest, as if the ones in between had never been sent.

use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use assert_no_alloc::assert_no_alloc;
use tutti_graph::{
    ChannelMap, Declaration, EventOutput, EventWriter, FixedRate, Graph, Io, Node, PrepareContext,
    PrepareError, Processor, Renderer, Samples, Timed, Ump,
};

use crate::alloc_hook::call_at_allocation;
use crate::nodes::{
    Counter, EventLatency, EventLog, LatencyDelay, OncePerBlockSource, Recorder, event_log,
    tagged_note_on,
};
use crate::rig::{Bits, Rng, audio_wire, event_wire, graph_f64, key, render_bits};

const BLOCK: usize = 16;

/// A source of one note a block that releases: a note-off when its wire or itself goes.
struct Releasing(u32);
struct ReleasingProcessor(u32, u32, EventOutput);

impl Node<f64> for Releasing {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.event_output(FixedRate::new(1).unwrap());
        declaration.set_final_call(FixedRate::new(1).unwrap());
        Ok((declaration, Box::new(ReleasingProcessor(self.0, 0, out))))
    }
}

impl ReleasingProcessor {
    fn off(&self, events: &mut EventWriter<'_>) {
        let word = 0x2080_0000 | (self.0 << 8) | (self.1 & 0xff);
        let _ = events.push(Timed {
            offset: Samples::ZERO,
            value: Ump::from_words(&[word]).unwrap(),
        });
    }
}

impl Processor<f64> for ReleasingProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.1 += 1;
        let offset = Samples::new(io.block_frames().get() - 1);
        let _ = io.event_output(self.2).push(Timed {
            offset,
            value: tagged_note_on((self.0 << 8) | (self.1 & 0xff)),
        });
    }

    fn end(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut events = io.event_output(self.2);
        self.off(&mut events);
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        self.off(events);
    }
}

struct Playing {
    graph: Graph<f64>,
    renderer: Renderer<f64>,
    events: EventLog,
}

const COUNTERS: [u64; 2] = [1, 2];
const DELAYS: [u64; 2] = [3, 4];
const PLAYER: u64 = 20;
const SOURCE: u64 = 21;
const LATE: u64 = 22;
const RECORDER: u64 = 23;

impl Playing {
    fn new() -> Self {
        let (mut graph, renderer, _log) = graph_f64(0, BLOCK);
        let events = event_log();
        for output in 100..103 {
            graph.add_output(key(output), ChannelMap::MONO).unwrap();
        }
        for lane in 0..2 {
            graph
                .add(key(COUNTERS[lane]), Counter(lane as f64 + 1.0))
                .unwrap();
            graph.add(key(DELAYS[lane]), LatencyDelay(8)).unwrap();
            graph
                .connect_audio(key(COUNTERS[lane]), key(DELAYS[lane]))
                .unwrap();
            graph
                .connect_audio(key(DELAYS[lane]), key(100 + lane as u64))
                .unwrap();
            // Past the delay of the other lane, so that a wire is delayed to match.
            graph.connect_audio(key(COUNTERS[lane]), key(102)).unwrap();
        }
        graph.add(key(PLAYER), Releasing(1)).unwrap();
        graph.add(key(SOURCE), OncePerBlockSource(5)).unwrap();
        graph.add(key(LATE), EventLatency(40)).unwrap();
        graph.add(key(RECORDER), Recorder(events.clone())).unwrap();
        graph.connect_events(key(PLAYER), key(RECORDER)).unwrap();
        graph.connect_events(key(SOURCE), key(LATE)).unwrap();
        graph.connect_events(key(LATE), key(RECORDER)).unwrap();
        graph.commit().unwrap();
        Self {
            graph,
            renderer,
            events,
        }
    }

    /// One random edit.
    fn edit(&mut self, rng: &mut Rng) {
        let graph = &mut self.graph;
        let lane = rng.below(2) as usize;
        match rng.below(7) {
            // A node with another latency, so that lines grow and shrink.
            0 => {
                graph.remove(key(DELAYS[lane])).unwrap();
                graph
                    .add(key(DELAYS[lane]), LatencyDelay(1 + rng.below(300) as usize))
                    .unwrap();
                graph
                    .connect_audio(key(COUNTERS[lane]), key(DELAYS[lane]))
                    .unwrap();
                graph
                    .connect_audio(key(DELAYS[lane]), key(100 + lane as u64))
                    .unwrap();
            }
            // A source with state, replaced.
            1 => {
                graph.remove(key(COUNTERS[lane])).unwrap();
                graph
                    .add(key(COUNTERS[lane]), Counter(rng.below(50) as f64))
                    .unwrap();
                graph
                    .connect_audio(key(COUNTERS[lane]), key(DELAYS[lane]))
                    .unwrap();
                graph.connect_audio(key(COUNTERS[lane]), key(102)).unwrap();
            }
            // The releasing player, gone or new.
            2 => {
                if graph.remove(key(PLAYER)).is_err() {
                    graph
                        .add(key(PLAYER), Releasing(2 + rng.below(9) as u32))
                        .unwrap();
                    graph.connect_events(key(PLAYER), key(RECORDER)).unwrap();
                }
            }
            // Its wire, off and on: a release.
            3 => {
                if graph.topology().declaration(key(PLAYER)).is_some() {
                    let wire = event_wire(graph, PLAYER, RECORDER);
                    if !graph.disconnect(wire).unwrap() {
                        graph.connect(wire).unwrap();
                    }
                }
            }
            // The delayed event way, longer or shorter.
            4 => {
                graph.remove(key(LATE)).unwrap();
                graph
                    .add(key(LATE), EventLatency(rng.below(200) as usize))
                    .unwrap();
                graph.connect_events(key(SOURCE), key(LATE)).unwrap();
                graph.connect_events(key(LATE), key(RECORDER)).unwrap();
            }
            // Its wire into the recorder, off and on.
            5 => {
                let wire = event_wire(graph, LATE, RECORDER);
                if !graph.disconnect(wire).unwrap() {
                    graph.connect(wire).unwrap();
                }
            }
            // An audio wire.
            _ => {
                let wire = audio_wire(graph, COUNTERS[lane], 102);
                if !graph.disconnect(wire).unwrap() {
                    graph.connect(wire).unwrap();
                }
            }
        }
    }

    fn render(&mut self) -> Bits {
        render_bits(&mut self.renderer, BLOCK)
    }

    fn recorded(&self) -> Vec<(u64, u32)> {
        self.events.lock().unwrap().clone()
    }
}

/// One graph commits after every edit, the other once before each block: the renderer takes the
/// same plans from both, so both sound the same and record the same events.
#[test]
fn commits_that_replace_an_untaken_one_sound_as_one_commit_of_all_the_edits() {
    let mut replaced = 0;
    for seed in 1..=300u64 {
        let (mut often, mut once) = (Playing::new(), Playing::new());
        let (mut often_rng, mut once_rng) = (Rng(seed), Rng(seed));
        let mut script = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        for step in 0..60 {
            let edits = script.below(5);
            for _ in 0..edits {
                often.edit(&mut often_rng);
                once.edit(&mut once_rng);
                let commit = often.graph.commit().unwrap();
                replaced += u32::from(commit.replaced.is_some());
                if script.below(4) == 0 {
                    often.graph.reclaim();
                }
            }
            once.graph.commit().unwrap();
            for block in 0..1 + script.below(3) {
                assert_eq!(
                    often.render(),
                    once.render(),
                    "seed {seed} step {step} block {block}"
                );
            }
            assert_eq!(often.recorded(), once.recorded(), "seed {seed} step {step}");
        }
        for _ in 0..40 {
            assert_eq!(often.render(), once.render(), "seed {seed} at the end");
        }
        // A line that reads an older one lets it go in one call, and the older is freed in the
        // next.
        for _ in 0..8 {
            often.graph.reclaim();
            once.graph.reclaim();
        }
        assert_eq!(
            often.graph.memory().allocated(),
            once.graph.memory().allocated(),
            "seed {seed}"
        );
        assert!(!often.recorded().is_empty());
    }
    assert!(replaced > 1000, "{replaced}");
}

/// A source of its number, in every frame.
struct Numbered(u64, Arc<Heard>);
struct NumberedProcessor(u64, Arc<Heard>);

/// What the blocks found: the number published for them, and whether a graph was older.
#[derive(Default)]
struct Heard {
    /// The last number published, in the low half, and the frame it is for, in the high.
    published: AtomicU64,
    late: AtomicU64,
    checked: AtomicU64,
}

impl Node<f64> for Numbered {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        Ok((
            Declaration::new(),
            Box::new(NumberedProcessor(self.0, Arc::clone(&self.1))),
        ))
    }
}

impl Processor<f64> for NumberedProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let published = self.1.published.load(Ordering::SeqCst);
        let (frame, number) = (published >> 32, published & 0xffff_ffff);
        if io.output_frame().get() >= frame {
            self.1.checked.fetch_add(1, Ordering::Relaxed);
            if self.0 < number {
                self.1.late.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// What is published after a commit returns, for a frame `margin` blocks on, is never read by a
/// block of an older graph. With `releasing`, every commit also removes a node with a final call,
/// so the renderer takes it in two blocks.
fn publish_after_commit(releasing: bool, margin: u64) -> (u64, u64) {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    let heard = Arc::new(Heard::default());
    graph.add_output(key(100), ChannelMap::MONO).unwrap();
    graph.add(key(1), Numbered(0, Arc::clone(&heard))).unwrap();
    graph.commit().unwrap();
    let metrics = graph.metrics().clone();
    let done = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&done);
    let audio = std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            assert_no_alloc(|| renderer.render(Samples::new(BLOCK), |_, _, _| {}));
            // A device's pause between callbacks, short enough that commits replace each other.
            for _ in 0..200 {
                std::hint::spin_loop();
            }
        }
        renderer
    });
    for number in 1..=20_000u64 {
        graph.remove(key(1)).unwrap();
        graph
            .add(key(1), Numbered(number, Arc::clone(&heard)))
            .unwrap();
        if releasing && graph.remove(key(2)).is_err() {
            graph.add(key(2), Releasing(1)).unwrap();
        }
        graph.commit().unwrap();
        let frame = metrics.frames_rendered() + margin * BLOCK as u64;
        heard
            .published
            .store(frame << 32 | number, Ordering::SeqCst);
        if number % 64 == 0 {
            graph.reclaim();
        }
    }
    done.store(true, Ordering::Relaxed);
    let _renderer = audio.join().unwrap();
    (
        heard.late.load(Ordering::Relaxed),
        heard.checked.load(Ordering::Relaxed),
    )
}

#[test]
fn what_is_published_after_a_commit_is_read_by_no_older_graph() {
    let (late, checked) = publish_after_commit(false, 2);
    assert!(checked > 0);
    assert_eq!(late, 0, "of {checked}");
}

#[test]
fn what_is_published_is_read_by_no_older_graph_while_commits_take_two_blocks() {
    let (late, checked) = publish_after_commit(true, 2);
    assert!(checked > 0);
    assert_eq!(late, 0, "of {checked}");
}

/// A counter and a delayed note stream play on while commits replace each other under them: no
/// sample of the counter and no note is lost or heard twice. Every 64th round stops the renderer
/// for two commits, so that some commits replace another however the threads are run.
#[test]
fn state_and_events_carry_on_while_commits_replace_each_other() {
    let (mut graph, mut renderer, _log) = graph_f64(2, BLOCK);
    let events = event_log();
    graph.add_output(key(100), ChannelMap::MONO).unwrap();
    graph.add(key(1), Counter(1.0)).unwrap();
    graph.add(key(SOURCE), OncePerBlockSource(5)).unwrap();
    graph.add(key(LATE), EventLatency(100)).unwrap();
    graph.add(key(RECORDER), Recorder(events.clone())).unwrap();
    graph.connect_audio(key(1), key(100)).unwrap();
    graph.connect_events(key(SOURCE), key(LATE)).unwrap();
    graph.connect_events(key(LATE), key(RECORDER)).unwrap();
    graph.commit().unwrap();
    let one = {
        graph.reclaim();
        graph.memory().allocated()
    };
    let done = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&done);
    let pause = Arc::new(AtomicBool::new(false));
    let is_paused = Arc::new(AtomicBool::new(false));
    let (asked, answer) = (Arc::clone(&pause), Arc::clone(&is_paused));
    let audio = std::thread::spawn(move || {
        let mut heard = Vec::with_capacity(1 << 24);
        while !stop.load(Ordering::Relaxed) && heard.len() < (1 << 24) - BLOCK {
            if asked.load(Ordering::Acquire) {
                answer.store(true, Ordering::Release);
                while asked.load(Ordering::Acquire) {
                    std::thread::yield_now();
                }
                answer.store(false, Ordering::Release);
            }
            renderer.render(Samples::new(BLOCK), |_, _, planes| {
                heard.extend_from_slice(planes.plane(0));
            });
            std::thread::yield_now();
        }
        (renderer, heard)
    });
    // Another part of the graph changes, with a node that delays the rest.
    let change = |graph: &mut Graph<f64>, number: u64| {
        if graph.remove(key(9)).is_err() {
            graph
                .add(key(9), LatencyDelay(1 + (number % 37) as usize))
                .unwrap();
        }
    };
    let (mut pauses, mut replaced) = (0, 0);
    for number in 0..20_000u64 {
        let pauses_here = number % 64 == 0 && !audio.is_finished();
        if pauses_here {
            pause.store(true, Ordering::Release);
            while !is_paused.load(Ordering::Acquire) && !audio.is_finished() {
                std::thread::yield_now();
            }
            change(&mut graph, number);
            graph.commit().unwrap();
            pauses += 1;
        }
        change(&mut graph, number);
        replaced += u32::from(graph.commit().unwrap().replaced.is_some());
        if pauses_here {
            pause.store(false, Ordering::Release);
            while is_paused.load(Ordering::Acquire) && !audio.is_finished() {
                std::thread::yield_now();
            }
            graph.reclaim();
        }
    }
    assert!(pauses > 0 && replaced >= pauses, "{replaced} of {pauses}");
    let _ = graph.remove(key(9));
    let last = graph.commit().unwrap().generation;
    while !graph.is_running(last) && !audio.is_finished() {
        std::thread::yield_now();
    }
    done.store(true, Ordering::Relaxed);
    let (_renderer, heard) = audio.join().unwrap();
    let first = heard[0];
    for (at, value) in heard.iter().enumerate() {
        assert_eq!(*value, first + at as f64, "sample {at}");
    }
    let tags: Vec<u32> = events
        .lock()
        .unwrap()
        .iter()
        .map(|(_, word)| *word)
        .collect();
    assert!(tags.len() > 10);
    for (at, word) in tags.iter().enumerate() {
        assert_eq!(*word, tagged_note_on(at as u32 + 1).words()[0], "note {at}");
    }
    graph.reclaim();
    assert_eq!(graph.memory().allocated(), one);
}

/// When the renderer takes its block, around the commit that may replace a waiting one.
#[derive(Clone, Copy)]
enum Block {
    Before,
    After,
    /// Just before this allocation of the commit, on its own thread.
    Within(usize),
}

/// A graph renders, commits a delayed way for audio and events, then commits one more edit, with
/// one block at `block`. Returns what that block and the next 20 sounded, the events, whether the
/// last commit replaced the one before, and whether the block was rendered.
fn commit_around_a_block(block: Block) -> (Vec<Bits>, Vec<(u64, u32)>, bool, bool) {
    let (mut graph, renderer, _log) = graph_f64(0, BLOCK);
    let events = event_log();
    graph.add_output(key(100), ChannelMap::MONO).unwrap();
    graph.add(key(1), Counter(1.0)).unwrap();
    graph.add(key(SOURCE), OncePerBlockSource(5)).unwrap();
    graph.add(key(RECORDER), Recorder(events.clone())).unwrap();
    graph.connect_audio(key(1), key(100)).unwrap();
    graph.connect_events(key(SOURCE), key(RECORDER)).unwrap();
    graph.commit().unwrap();
    let renderer = Rc::new(RefCell::new(renderer));
    let heard = Rc::new(RefCell::new(Vec::new()));
    let is_rendered = Rc::new(Cell::new(false));
    let render = {
        let (renderer, heard) = (Rc::clone(&renderer), Rc::clone(&heard));
        move || {
            let bits = render_bits(&mut renderer.borrow_mut(), BLOCK);
            heard.borrow_mut().push(bits);
        }
    };
    render();
    graph.add(key(2), LatencyDelay(40)).unwrap();
    graph.connect_audio(key(1), key(2)).unwrap();
    graph.connect_audio(key(2), key(100)).unwrap();
    graph.add(key(LATE), EventLatency(100)).unwrap();
    graph.connect_events(key(SOURCE), key(LATE)).unwrap();
    graph.connect_events(key(LATE), key(RECORDER)).unwrap();
    graph.commit().unwrap();
    graph.add(key(3), Counter(0.5)).unwrap();
    graph.connect_audio(key(3), key(100)).unwrap();
    let within = {
        let (render, is_rendered) = (render.clone(), Rc::clone(&is_rendered));
        move || {
            render();
            is_rendered.set(true);
        }
    };
    let commit = match block {
        Block::Before => {
            within();
            graph.commit().unwrap()
        }
        Block::After => {
            let commit = graph.commit().unwrap();
            within();
            commit
        }
        Block::Within(at) => call_at_allocation(at, within, || graph.commit().unwrap()),
    };
    for _ in 0..20 {
        render();
    }
    let heard = heard.borrow().clone();
    let events = events.lock().unwrap().clone();
    (heard, events, commit.replaced.is_some(), is_rendered.get())
}

/// The renderer takes its block at every point of a commit that is about to replace the waiting
/// one, the points after the commit has started to build the replacement included. It then sounds
/// as if the block had come before the commit, or, once the replacement is in place, after it.
#[test]
fn a_commit_that_the_renderer_overtakes_follows_the_one_it_took() {
    let before = commit_around_a_block(Block::Before);
    let after = commit_around_a_block(Block::After);
    assert!(!before.2 && after.2);
    assert_ne!((&before.0, &before.1), (&after.0, &after.1));
    let (mut overtaken, mut at) = (0, 0);
    loop {
        let (heard, events, replaced, is_rendered) = commit_around_a_block(Block::Within(at));
        if !is_rendered {
            break;
        }
        let expected = if replaced { &after } else { &before };
        assert_eq!(heard, expected.0, "allocation {at}");
        assert_eq!(events, expected.1, "allocation {at}");
        overtaken += u32::from(!replaced);
        at += 1;
    }
    // The commit allocates many times before it can replace, so most of these overtook it.
    assert!(overtaken > 10, "{overtaken} of {at}");
}

/// A processor whose drop is a bug of the app.
struct Bomb;
struct BombProcessor;

impl Node<f64> for Bomb {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        Ok((Declaration::new(), Box::new(BombProcessor)))
    }
}

impl Processor<f64> for BombProcessor {
    fn process(&mut self, _: &mut Io<'_, '_, f64>) {}
}

impl Drop for BombProcessor {
    fn drop(&mut self) {
        panic!("the app's drop panics");
    }
}

/// The instance a commit replaced holds the last of a removed node's processor, whose drop
/// panics out of the commit: the replacement is sent all the same, and the graph knows it.
#[test]
fn a_panic_in_the_drop_of_a_replaced_processor_leaves_the_graph_in_step() {
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    graph.add(key(1), Bomb).unwrap();
    let waiting = graph.commit().unwrap().generation;
    graph.remove(key(1)).unwrap();
    let panicked = catch_unwind(AssertUnwindSafe(|| graph.commit().map(|_| ())));
    assert!(panicked.is_err());
    render_bits(&mut renderer, BLOCK);
    assert!(graph.is_running(waiting));
    graph.add_output(key(100), ChannelMap::MONO).unwrap();
    let next = graph.commit().unwrap();
    assert_eq!(next.replaced, None);
    assert!(!graph.is_running(next.generation), "not taken yet");
}
