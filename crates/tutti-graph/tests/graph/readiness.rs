//! A node with a readiness and no work: what it notifies reaches who waits for the graph's
//! readiness.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Wake, Waker};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use assert_no_alloc::assert_no_alloc;
use tutti_graph::{
    AudioOutput, BackgroundWork, ChannelMap, Declaration, Graph, Io, Node, NodeKey, Notifier,
    Notifiers, PrepareContext, PrepareError, Processor, Readiness, RenderMode, Renderer, Samples,
    WorkQueue,
};
use tutti_rt_notify::Listener;

/// A guard against a hang, never a speed claim.
const HANG: Duration = Duration::from_secs(20);

/// What a test sees of a node, and tells it to do.
#[derive(Default)]
struct Probe {
    /// The processor becomes ready at its next block.
    is_due: AtomicBool,
    is_ready: AtomicBool,
    /// The notifier of the last `prepare`.
    notifier: std::sync::Mutex<Option<Notifier>>,
}

impl Probe {
    fn is_closed(&self) -> bool {
        self.notifier.lock().unwrap().as_ref().unwrap().is_closed()
    }
}

/// A node whose processor alone makes it ready.
#[derive(Default)]
struct Primed {
    probe: Arc<Probe>,
    has_readiness: bool,
}

struct PrimedProcessor {
    probe: Arc<Probe>,
    notifier: Notifier,
    out: AudioOutput,
}

struct PrimedReadiness(Arc<Probe>);

impl Node<f32> for Primed {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        let notifier = cx.notifier();
        *self.probe.notifier.lock().unwrap() = Some(notifier.clone());
        let processor = PrimedProcessor {
            probe: Arc::clone(&self.probe),
            notifier,
            out,
        };
        Ok((declaration, Box::new(processor)))
    }

    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> {
        None
    }

    fn readiness(&self) -> Option<Box<dyn Readiness>> {
        let readiness = PrimedReadiness(Arc::clone(&self.probe));
        self.has_readiness
            .then(|| Box::new(readiness) as Box<dyn Readiness>)
    }
}

impl Processor<f32> for PrimedProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.audio_output(self.out).plane_mut(0).fill(0.0);
        if self.probe.is_due.swap(false, Ordering::SeqCst) {
            self.probe.is_ready.store(true, Ordering::SeqCst);
            self.notifier.notify();
        }
    }
}

impl Readiness for PrimedReadiness {
    fn is_ready(&self) -> bool {
        self.0.is_ready.load(Ordering::SeqCst)
    }
}

fn primed() -> (Primed, Arc<Probe>) {
    let node = Primed {
        probe: Arc::default(),
        has_readiness: true,
    };
    let probe = Arc::clone(&node.probe);
    (node, probe)
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Sleeps until `listener` is notified, looking at nothing meanwhile.
#[track_caller]
fn sleep_until_notified(listener: &mut Listener) {
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut notified = pin!(listener.notified());
    let start = Instant::now();
    while notified.as_mut().poll(&mut cx).is_pending() {
        assert!(start.elapsed() < HANG, "never notified");
        thread::park_timeout(HANG);
    }
}

/// A graph, its queue served by two threads, and one who waits for its readiness.
struct Waited {
    graph: Graph<f32>,
    renderer: Renderer<f32>,
    queue: WorkQueue,
    listener: Listener,
    threads: Vec<thread::JoinHandle<()>>,
    /// The waiter's notifiers, and the thread that wakes for them.
    _notifiers: Notifiers,
}

impl Waited {
    fn new(mode: RenderMode) -> Self {
        let parts = Graph::<f32>::builder()
            .workers(0)
            .mode(mode)
            .build()
            .unwrap();
        let mut graph = parts.graph;
        let queue = parts.work_queue;
        let threads = (0..2)
            .map(|_| {
                let queue = queue.clone();
                thread::spawn(move || queue.run(|failure| panic!("{}", failure.error())))
            })
            .collect();
        let (notifiers, tick) = Notifiers::new();
        if let Some(tick) = tick {
            thread::spawn(move || tick.run());
        }
        let (notifier, listener) = notifiers.notifier();
        graph.add_change_notifier(notifier);
        Self {
            graph,
            renderer: parts.renderer,
            queue,
            listener,
            threads,
            _notifiers: notifiers,
        }
    }

    fn add(&mut self, key: u64, node: Primed) {
        self.graph.add(NodeKey::new(key), node).unwrap();
    }

    /// Sends the edits and has the renderer take them.
    fn commit(&mut self) {
        let ticket = self.graph.commit().unwrap().generation;
        while !self.graph.running().generation.has_reached(ticket) {
            self.render();
        }
    }

    fn render(&mut self) {
        let renderer = &mut self.renderer;
        assert_no_alloc(|| renderer.render(Samples::new(64), |_, _, _| {}));
    }

    /// Has the node of `probe` become ready in a block, and sleeps until notified of it. What was
    /// notified before the block is forgotten, so that it does not count.
    #[track_caller]
    fn sleep_until_notified_of(&mut self, probe: &Probe) {
        let mut cx = Context::from_waker(Waker::noop());
        while pin!(self.listener.notified()).poll(&mut cx).is_ready() {}
        probe.is_due.store(true, Ordering::SeqCst);
        self.render();
        sleep_until_notified(&mut self.listener);
        assert!(self.graph.is_ready());
    }
}

impl Drop for Waited {
    fn drop(&mut self) {
        self.queue.close();
        for thread in self.threads.drain(..) {
            thread.join().unwrap();
        }
    }
}

/// The waiter sleeps and nothing but the node's own notification can wake it. A node with no work
/// is heard of more than once.
#[test]
fn a_waiter_hears_of_a_node_without_work() {
    for mode in [RenderMode::Realtime, RenderMode::Offline] {
        let mut waited = Waited::new(mode);
        let (node, probe) = primed();
        waited.add(1, node);
        waited.commit();
        for _ in 0..3 {
            probe.is_ready.store(false, Ordering::SeqCst);
            assert!(!waited.graph.is_ready());
            waited.sleep_until_notified_of(&probe);
        }
    }
}

/// What was notified before any thread served, as in `prepare`, is passed on by the first that
/// does; with no thread of its own, by a call of `run_for`.
#[test]
fn a_notification_before_the_queue_is_served_is_not_lost() {
    let parts = Graph::<f32>::builder().workers(0).build().unwrap();
    let mut graph = parts.graph;
    let (notifiers, _tick) = Notifiers::new();
    let (notifier, mut listener) = notifiers.notifier();
    graph.add_change_notifier(notifier);
    let (node, probe) = primed();
    graph.add(NodeKey::new(1), node).unwrap();
    probe.notifier.lock().unwrap().as_ref().unwrap().notify();
    let mut is_notified = || {
        notifiers.tick();
        let mut cx = Context::from_waker(Waker::noop());
        pin!(listener.notified()).poll(&mut cx).is_ready()
    };
    assert!(!is_notified(), "no thread has served");
    parts.work_queue.run_for(HANG, |_| {});
    let start = Instant::now();
    while !is_notified() {
        assert!(start.elapsed() < HANG);
        thread::yield_now();
    }
    // And the next one too.
    probe.notifier.lock().unwrap().as_ref().unwrap().notify();
    while !is_notified() {
        assert!(start.elapsed() < HANG);
        parts.work_queue.run_for(Duration::from_millis(1), |_| {});
    }
}

/// A notification that lands while the queue is taking the one before is not the last one the node
/// is heard with.
#[test]
fn a_node_that_notifies_without_pause_is_still_heard_afterwards() {
    let mut waited = Waited::new(RenderMode::Realtime);
    let (node, probe) = primed();
    waited.add(1, node);
    waited.commit();
    let notifier = probe.notifier.lock().unwrap().clone().unwrap();
    for _ in 0..20 {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(3) {
            notifier.notify();
        }
        // So that none of those is taken for the one after.
        thread::sleep(Duration::from_millis(10));
        probe.is_ready.store(false, Ordering::SeqCst);
        waited.sleep_until_notified_of(&probe);
    }
}

/// The notifier of a node follows the node: open while the graph keeps it, through a transaction
/// that fails, and closed once the node is gone. The one in its place is heard.
#[test]
fn a_node_without_work_is_heard_for_as_long_as_the_graph_keeps_it() {
    let mut waited = Waited::new(RenderMode::Realtime);
    let (node, old) = primed();
    waited.add(1, node);
    waited.commit();

    let (undone_node, undone) = primed();
    let result: Result<(), ()> = waited.graph.transaction(|graph| {
        graph.remove(NodeKey::new(1)).unwrap();
        assert!(!old.is_closed(), "it may come back");
        graph.add(NodeKey::new(1), undone_node).unwrap();
        Err(())
    });
    assert_eq!(result, Err(()));
    assert!(undone.is_closed());
    assert!(!old.is_closed() && !waited.graph.is_ready());
    waited.sleep_until_notified_of(&old);

    // Replaced under its key.
    waited.graph.remove(NodeKey::new(1)).unwrap();
    assert!(old.is_closed(), "it is gone for good");
    let (node, new) = primed();
    waited.add(1, node);
    waited.commit();
    assert!(!waited.graph.is_ready());
    waited.sleep_until_notified_of(&new);

    waited.graph.remove(NodeKey::new(1)).unwrap();
    assert!(new.is_closed());
    waited.commit();
    assert!(waited.graph.is_ready());
}

/// With nothing to wait for and no work, a node has nobody to notify. With something to wait for,
/// a queue that is closed does not make it ready: blocks do, not the queue.
#[test]
fn a_node_without_work_is_asked_whatever_becomes_of_the_queue() {
    let mut waited = Waited::new(RenderMode::Realtime);
    let node = Primed::default();
    let deaf = Arc::clone(&node.probe);
    waited.add(1, node);
    assert!(deaf.is_closed());
    let (node, probe) = primed();
    waited.add(2, node);
    assert!(!probe.is_closed());
    waited.commit();
    waited.queue.close();
    assert!(probe.is_closed(), "nobody serves its notifications");
    assert!(!waited.graph.is_ready());
    probe.is_due.store(true, Ordering::SeqCst);
    waited.render();
    assert!(waited.graph.is_ready());
    // Nodes still come and go.
    waited.graph.remove(NodeKey::new(2)).unwrap();
    let (node, late) = primed();
    waited.add(3, node);
    assert!(late.is_closed());
}
