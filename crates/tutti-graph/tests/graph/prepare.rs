//! A commit in two parts, [`Graph::prepare_commit`] and [`PreparedCommit::send`]: what the send
//! does not do, so that its caller may hold a lock, and what happens when the renderer moves in
//! between.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tutti_graph::{
    AudioOutput, ChannelMap, Declaration, Graph, Io, Node, PrepareContext, PrepareError, Processor,
    Renderer, Samples, SendError,
};

use crate::alloc_hook::count_allocations;
use crate::nodes::{OncePerBlockSource, Recorder, event_log};
use crate::rig::{BLOCK, graph_f64, key};

/// What the drops of the processors found.
#[derive(Default)]
struct Drops {
    /// The lock of the caller, which every drop takes.
    lock: Mutex<()>,
    count: AtomicUsize,
    /// The drops that found the lock taken, and so would have waited for it for ever.
    while_locked: AtomicUsize,
}

/// A source whose processor takes the caller's lock when it is dropped.
struct Locking(Arc<Drops>);
struct LockingProcessor(Arc<Drops>, AudioOutput);

impl Node<f64> for Locking {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        let processor = LockingProcessor(Arc::clone(&self.0), out);
        Ok((declaration, Box::new(processor)))
    }
}

impl Processor<f64> for LockingProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        io.audio_output(self.1).plane_mut(0).fill(1.0);
    }
}

impl Drop for LockingProcessor {
    fn drop(&mut self) {
        if self.0.lock.try_lock().is_err() {
            self.0.while_locked.fetch_add(1, Ordering::Relaxed);
        }
        self.0.count.fetch_add(1, Ordering::Relaxed);
    }
}

/// A graph with an output, and a `Locking` source into it.
fn playing(drops: &Arc<Drops>) -> (Graph<f64>, Renderer<f64>) {
    let (mut graph, renderer, _log) = graph_f64(0, BLOCK);
    graph.add_output(key(100), ChannelMap::MONO).unwrap();
    add_source(&mut graph, drops);
    (graph, renderer)
}

fn add_source(graph: &mut Graph<f64>, drops: &Arc<Drops>) {
    graph.add(key(1), Locking(Arc::clone(drops))).unwrap();
    graph.connect_audio(key(1), key(100)).unwrap();
}

/// The first sample of the next block.
fn heard(renderer: &mut Renderer<f64>) -> f64 {
    let mut first = f64::NAN;
    renderer.render(Samples::new(BLOCK), |_, _, planes| {
        first = planes.plane(0)[0]
    });
    first
}

/// Checks that no drop found the lock taken, and that `count` processors have been dropped.
#[track_caller]
fn assert_drops(drops: &Drops, count: usize) {
    assert_eq!(
        drops.while_locked.load(Ordering::Relaxed),
        0,
        "under the lock"
    );
    assert_eq!(drops.count.load(Ordering::Relaxed), count);
}

#[test]
fn a_send_keeps_the_processors_of_the_commit_it_replaces() {
    let drops = Arc::new(Drops::default());
    let (mut graph, _renderer) = playing(&drops);
    // Not taken: the next one replaces it, and only it holds the source.
    graph.commit().unwrap();
    graph.remove(key(1)).unwrap();
    let prepared = graph.prepare_commit().unwrap();
    let lock = drops.lock.lock().unwrap();
    assert!(prepared.send().unwrap().replaced.is_some());
    assert_drops(&drops, 0);
    drop(lock);
    graph.reclaim();
    assert_drops(&drops, 1);
}

#[test]
fn a_send_that_is_overtaken_keeps_what_the_renderer_gave_back() {
    let drops = Arc::new(Drops::default());
    let (mut graph, mut renderer) = playing(&drops);
    graph.commit().unwrap();
    heard(&mut renderer);
    graph.remove(key(1)).unwrap();
    let first = graph.commit().unwrap();
    graph.add_output(key(101), ChannelMap::MONO).unwrap();
    let prepared = graph.prepare_commit().unwrap();
    // The renderer takes the waiting commit, and gives back the one that holds the source.
    heard(&mut renderer);
    let lock = drops.lock.lock().unwrap();
    assert_eq!(prepared.send(), Err(SendError::Overtaken));
    assert_drops(&drops, 0);
    drop(lock);
    let next = graph.prepare_commit().unwrap();
    assert_drops(&drops, 1);
    let second = next.send().unwrap();
    assert_eq!(second.replaced, None);
    heard(&mut renderer);
    assert!(graph.is_running(second.generation) && graph.is_running(first.generation));
}

/// The renderer gives its instance back as it is dropped, so the send finds one that only it holds.
#[test]
fn a_send_to_a_dropped_renderer_keeps_what_it_gave_back() {
    let drops = Arc::new(Drops::default());
    let (mut graph, mut renderer) = playing(&drops);
    graph.commit().unwrap();
    heard(&mut renderer);
    graph.remove(key(1)).unwrap();
    let prepared = graph.prepare_commit().unwrap();
    drop(renderer);
    let lock = drops.lock.lock().unwrap();
    assert_eq!(prepared.send(), Err(SendError::Disconnected));
    assert_drops(&drops, 0);
    drop(lock);
    graph.reclaim();
    assert_drops(&drops, 1);
}

/// The same with a commit that waits, which nobody has overtaken.
#[test]
fn a_replacing_send_says_that_the_renderer_is_dropped() {
    let drops = Arc::new(Drops::default());
    let (mut graph, renderer) = playing(&drops);
    graph.commit().unwrap();
    graph.remove(key(1)).unwrap();
    let prepared = graph.prepare_commit().unwrap();
    drop(renderer);
    let lock = drops.lock.lock().unwrap();
    assert_eq!(prepared.send(), Err(SendError::Disconnected));
    assert_drops(&drops, 0);
    drop(lock);
    graph.reclaim();
    assert_drops(&drops, 1);
}

/// What the renderer had when the commit was built to follow it stays what is heard until the send.
#[test]
fn a_built_commit_is_heard_once_it_is_sent() {
    let drops = Arc::new(Drops::default());
    let (mut graph, mut renderer) = playing(&drops);
    graph.commit().unwrap();
    assert_eq!(heard(&mut renderer), 1.0);
    graph.remove(key(1)).unwrap();
    let prepared = graph.prepare_commit().unwrap();
    assert_eq!(heard(&mut renderer), 1.0);
    let commit = prepared.send().unwrap();
    assert_eq!(heard(&mut renderer), 0.0);
    assert!(graph.is_running(commit.generation));
}

/// One more source, sent after `count` others: what the send allocates and frees.
fn send_after(count: usize, is_replacing: bool) -> (usize, usize) {
    let drops = Arc::new(Drops::default());
    let (mut graph, mut renderer, _log) = graph_f64(0, BLOCK);
    graph.add_output(key(100), ChannelMap::MONO).unwrap();
    graph.add(key(4), Recorder(event_log())).unwrap();
    for source in 0..count {
        let source = 1_000 + source as u64;
        graph.add(key(source), Locking(Arc::clone(&drops))).unwrap();
        graph.connect_audio(key(source), key(100)).unwrap();
        // An event wire each, for the wires a commit records.
        let notes = 1_000_000 + source;
        graph.add(key(notes), OncePerBlockSource(5)).unwrap();
        graph.connect_events(key(notes), key(4)).unwrap();
    }
    graph.commit().unwrap();
    heard(&mut renderer);
    heard(&mut renderer);
    if is_replacing {
        graph.add(key(2), Locking(Arc::clone(&drops))).unwrap();
        graph.commit().unwrap();
    }
    graph.add(key(3), Locking(Arc::clone(&drops))).unwrap();
    let prepared = graph.prepare_commit().unwrap();
    let (sent, allocations, frees) = count_allocations(|| prepared.send());
    assert_eq!(sent.unwrap().replaced.is_some(), is_replacing);
    (allocations, frees)
}

#[test]
fn a_send_allocates_as_little_for_a_large_graph_as_for_a_small_one() {
    for is_replacing in [false, true] {
        let small = send_after(10, is_replacing);
        assert_eq!(send_after(1_000, is_replacing), small);
        assert!(small.0 <= 4 && small.1 == 0, "{small:?}");
    }
}
