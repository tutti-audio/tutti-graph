//! The queue of background work: when work arrives, is asked, is stepped and is dropped.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use tutti_graph::{
    AudioOutput, BackgroundWork, ChannelMap, Declaration, Due, Graph, Io, Node, NodeKey, Notifier,
    PrepareContext, PrepareError, Processor, Readiness, Renderer, Samples, Seconds, WorkContext,
    WorkError, WorkQueue,
};

/// A guard against a hang, never a speed claim.
const HANG: Duration = Duration::from_secs(20);

/// What a test sees of one work, and tells it to do.
#[derive(Default)]
struct Probe {
    asks: AtomicUsize,
    steps: Mutex<Vec<Instant>>,
    drops: AtomicUsize,
    /// Set for a step to be due at once, until the step is taken.
    pending: AtomicBool,
    /// How long until this one runs out, in milliseconds, of a pending step.
    runs_out: AtomicUsize,
    delay: AtomicUsize,
    fails: AtomicBool,
    panics: AtomicBool,
    done: AtomicBool,
    notifier: Mutex<Option<Notifier>>,
    on_drop: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Probe {
    fn pending() -> Arc<Self> {
        let probe = Self::default();
        probe.pending.store(true, Ordering::SeqCst);
        Arc::new(probe)
    }

    fn step_count(&self) -> usize {
        self.steps.lock().unwrap().len()
    }

    fn drop_count(&self) -> usize {
        self.drops.load(Ordering::SeqCst)
    }

    fn ask_count(&self) -> usize {
        self.asks.load(Ordering::SeqCst)
    }

    /// Makes a step due and says so, as a node's processor does.
    fn want(&self) {
        self.pending.store(true, Ordering::SeqCst);
        self.notify();
    }

    fn notify(&self) {
        let notifier = self.notifier.lock().unwrap();
        notifier.as_ref().expect("the work was asked").notify();
    }
}

struct Work(Arc<Probe>);

impl BackgroundWork for Work {
    fn due(&mut self, cx: &mut WorkContext<'_>) -> Due {
        let probe = &self.0;
        probe.asks.fetch_add(1, Ordering::SeqCst);
        *probe.notifier.lock().unwrap() = Some(cx.notifier().clone());
        if probe.done.load(Ordering::SeqCst) {
            Due::Done
        } else if probe.pending.load(Ordering::SeqCst) {
            let millis = probe.runs_out.load(Ordering::SeqCst);
            Due::Now {
                runs_out: Seconds::new(millis as f64 / 1000.0),
            }
        } else {
            Due::After {
                wait: Duration::from_secs(3600),
                runs_out: None,
            }
        }
    }

    fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
        let probe = &self.0;
        probe.pending.store(false, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(
            probe.delay.load(Ordering::SeqCst) as u64
        ));
        probe.steps.lock().unwrap().push(Instant::now());
        assert!(!probe.panics.load(Ordering::SeqCst), "a bug in the step");
        if probe.fails.load(Ordering::SeqCst) {
            return Err(WorkError::new("the disk is gone").with_name("kick.wav"));
        }
        Ok(())
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let on_drop = self.0.on_drop.lock().unwrap().take();
        if let Some(on_drop) = on_drop {
            on_drop();
        }
        self.0.drops.fetch_add(1, Ordering::SeqCst);
    }
}

/// A node with work, which notifies it in every block if asked to, and says it is prepared once
/// the work has been stepped.
struct Worker {
    probe: Arc<Probe>,
    notifies: bool,
}

struct WorkerProcessor {
    probe: Arc<Probe>,
    notifies: bool,
    out: AudioOutput,
}

impl Node<f32> for Worker {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        let processor = WorkerProcessor {
            probe: Arc::clone(&self.probe),
            notifies: self.notifies,
            out,
        };
        Ok((declaration, Box::new(processor)))
    }

    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> {
        Some(Box::new(Work(Arc::clone(&self.probe))))
    }

    fn readiness(&self) -> Option<Box<dyn Readiness>> {
        Some(Box::new(Stepped(Arc::clone(&self.probe))))
    }
}

impl Processor<f32> for WorkerProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.audio_output(self.out).plane_mut(0).fill(0.0);
        if self.notifies {
            // A test's lock, which the audio thread of a real node would not take.
            self.probe.notify();
        }
    }
}

struct Stepped(Arc<Probe>);

impl Readiness for Stepped {
    fn is_prepared(&self, locates: u64) -> bool {
        self.0.step_count() as u64 > locates
    }
}

fn graph() -> (Graph<f32>, Renderer<f32>, WorkQueue) {
    let parts = Graph::<f32>::builder().workers(0).build().unwrap();
    (parts.graph, parts.renderer, parts.work)
}

fn worker(probe: &Arc<Probe>) -> Worker {
    Worker {
        probe: Arc::clone(probe),
        notifies: false,
    }
}

fn render(renderer: &mut Renderer<f32>) {
    renderer.render(Samples::new(64), |_, _, _| {});
}

type Errors = mpsc::Receiver<(Option<NodeKey>, String)>;

/// `count` threads running the queue, joined by the returned function.
fn serve(queue: &WorkQueue, count: usize) -> (Vec<thread::JoinHandle<()>>, Errors) {
    let (sender, errors) = mpsc::channel();
    let threads = (0..count)
        .map(|_| {
            let (queue, sender) = (queue.clone(), sender.clone());
            thread::spawn(move || {
                queue.run(|key, error| {
                    let _ = sender.send((key, error.to_string()));
                });
            })
        })
        .collect();
    (threads, errors)
}

fn join(threads: Vec<thread::JoinHandle<()>>) {
    wait_until("run returns", || {
        threads.iter().all(thread::JoinHandle::is_finished)
    });
    for thread in threads {
        thread.join().unwrap();
    }
}

#[track_caller]
fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < HANG, "{what}");
        thread::sleep(Duration::from_micros(200));
    }
}

/// Takes all steps that are due, on this thread.
fn drain(queue: &WorkQueue) {
    wait_until("the steps end", || {
        queue.run_for(Duration::from_millis(1), |_, _| {}) > Duration::ZERO
    });
}

#[test]
fn work_arrives_at_the_commit_that_sends_its_node() {
    let (mut graph, _renderer, queue) = graph();
    let (kept, taken_back) = (Probe::pending(), Probe::pending());
    graph.add(NodeKey::new(1), worker(&kept)).unwrap();
    graph.add(NodeKey::new(2), worker(&taken_back)).unwrap();
    drain(&queue);
    assert_eq!((kept.ask_count(), kept.step_count()), (0, 0));
    graph.remove(NodeKey::new(2)).unwrap();
    assert_eq!(taken_back.drop_count(), 1);
    graph.commit().unwrap();
    drain(&queue);
    assert_eq!(kept.step_count(), 1);
    assert_eq!(taken_back.ask_count(), 0);
}

#[test]
fn a_refused_add_takes_no_work() {
    let (mut graph, _renderer, queue) = graph();
    let probe = Probe::pending();
    graph.add_output(NodeKey::new(1), ChannelMap::MONO).unwrap();
    let error = graph.add(NodeKey::new(1), worker(&probe)).unwrap_err();
    // The node still has it, and gives it when it is accepted.
    graph.add(NodeKey::new(2), error.into_node()).unwrap();
    graph.commit().unwrap();
    drain(&queue);
    assert_eq!(probe.step_count(), 1);
}

#[test]
fn the_work_of_a_removed_node_goes_once_the_renderer_runs_without_it() {
    let (mut graph, mut renderer, queue) = graph();
    let probe = Probe::pending();
    graph.add(NodeKey::new(1), worker(&probe)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer);
    drain(&queue);

    graph.remove(NodeKey::new(1)).unwrap();
    graph.commit().unwrap();
    graph.reclaim();
    drain(&queue);
    assert_eq!(probe.drop_count(), 0, "the node still plays");
    render(&mut renderer);
    graph.reclaim();
    assert_eq!(probe.drop_count(), 0, "not inside a call of the graph");
    drain(&queue);
    assert_eq!(probe.drop_count(), 1);
}

#[test]
fn run_ends_when_the_graph_is_dropped_or_the_queue_closed() {
    for closes in [false, true] {
        let (mut graph, _renderer, queue) = graph();
        let probe = Probe::pending();
        graph.add(NodeKey::new(1), worker(&probe)).unwrap();
        graph.commit().unwrap();
        let (threads, _errors) = serve(&queue, 3);
        wait_until("a step", || probe.step_count() == 1);
        let graph = if closes {
            queue.close();
            Some(graph)
        } else {
            drop(graph);
            None
        };
        join(threads);
        assert_eq!(probe.drop_count(), 1);
        // Work added from now on is dropped at once.
        let late = Probe::pending();
        let _ = queue.add(Box::new(Work(Arc::clone(&late))));
        assert_eq!(late.drop_count(), 1);
        drop(graph);
    }
}

#[test]
fn the_last_clone_takes_the_work_with_it() {
    let (graph, _renderer, queue) = graph();
    let probe = Probe::pending();
    let _ = queue.add(Box::new(Work(Arc::clone(&probe))));
    let clone = queue.clone();
    drop(queue);
    assert_eq!(probe.drop_count(), 0);
    drop(clone);
    assert_eq!(probe.drop_count(), 1);
    drop(graph);
}

#[test]
fn work_that_is_done_is_dropped() {
    let (_graph, _renderer, queue) = graph();
    let probe = Probe::pending();
    let _ = queue.add(Box::new(Work(Arc::clone(&probe))));
    drain(&queue);
    probe.done.store(true, Ordering::SeqCst);
    probe.notify();
    thread::sleep(Duration::from_millis(15));
    drain(&queue);
    assert_eq!(probe.drop_count(), 1);
}

#[test]
fn errors_come_with_the_key_and_a_panic_ends_only_its_own_work() {
    let (mut graph, mut renderer, queue) = graph();
    let (failing, panicking) = (Probe::pending(), Probe::pending());
    failing.fails.store(true, Ordering::SeqCst);
    panicking.panics.store(true, Ordering::SeqCst);
    graph.add(NodeKey::new(7), worker(&failing)).unwrap();
    graph.add(NodeKey::new(8), worker(&panicking)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer);
    let (threads, errors) = serve(&queue, 2);
    let mut got = [(); 2].map(|()| errors.recv_timeout(HANG).unwrap());
    got.sort();
    assert_eq!(
        got[0],
        (Some(NodeKey::new(7)), "kick.wav: the disk is gone".into())
    );
    assert_eq!(got[1].0, Some(NodeKey::new(8)));
    assert!(got[1].1.contains("a bug in the step"), "{}", got[1].1);
    wait_until("it is dropped", || panicking.drop_count() == 1);
    // The one that failed is still stepped.
    failing.want();
    wait_until("a second step", || failing.step_count() == 2);
    assert_eq!(failing.drop_count(), 0);
    drop(graph);
    join(threads);
}

#[test]
fn a_notification_asks_its_own_work_and_no_other() {
    let (_graph, _renderer, queue) = graph();
    let probes: Vec<_> = (0..50).map(|_| Probe::pending()).collect();
    for probe in &probes {
        let _ = queue.add(Box::new(Work(Arc::clone(probe))));
    }
    drain(&queue);
    thread::sleep(Duration::from_millis(15));
    let before: Vec<_> = probes.iter().map(|probe| probe.ask_count()).collect();
    probes[30].want();
    drain(&queue);
    for (index, probe) in probes.iter().enumerate() {
        let asked = probe.ask_count() - before[index];
        assert_eq!(
            asked > 0,
            index == 30,
            "work {index} was asked {asked} times"
        );
    }
    assert_eq!(probes[30].step_count(), 2);
}

#[test]
fn the_step_that_runs_out_first_is_taken_first() {
    let (_graph, _renderer, queue) = graph();
    let probes: Vec<_> = [500, 100, 300]
        .map(|millis| {
            let probe = Probe::pending();
            probe.runs_out.store(millis, Ordering::SeqCst);
            let _ = queue.add(Box::new(Work(Arc::clone(&probe))));
            probe
        })
        .into();
    drain(&queue);
    let at = |index: usize| probes[index].steps.lock().unwrap()[0];
    assert!(at(1) < at(2) && at(2) < at(0));
}

#[test]
fn a_notification_right_after_a_step_waits_ten_milliseconds() {
    let (_graph, _renderer, queue) = graph();
    let probe = Probe::pending();
    let _ = queue.add(Box::new(Work(Arc::clone(&probe))));
    let (threads, _errors) = serve(&queue, 1);
    wait_until("a step", || probe.step_count() == 1);
    for round in 2..6 {
        probe.want();
        wait_until("a step", || probe.step_count() == round);
        let steps = probe.steps.lock().unwrap();
        let gap = steps[round - 1] - steps[round - 2];
        assert!(gap >= Duration::from_millis(10), "{gap:?}");
    }
    // After a quiet time it is at once: the quickest of a few rounds, as a loaded machine can
    // delay any one of them.
    let quickest = (6..16)
        .map(|round| {
            thread::sleep(Duration::from_millis(15));
            let start = Instant::now();
            probe.want();
            wait_until("a step", || probe.step_count() == round);
            start.elapsed()
        })
        .min();
    assert!(quickest < Some(Duration::from_millis(9)), "{quickest:?}");
    queue.close();
    join(threads);
}

/// One thread is in a long step. The other has to have taken over the waiting, or the
/// notification stays unseen until the long step ends.
#[test]
fn a_long_step_on_one_thread_leaves_the_others_their_notifications() {
    for count in [2, 3] {
        let (_graph, _renderer, queue) = graph();
        let (slow, quick) = (Probe::pending(), Probe::pending());
        let _ = queue.add(Box::new(Work(Arc::clone(&slow))));
        let _ = queue.add(Box::new(Work(Arc::clone(&quick))));
        let (threads, _errors) = serve(&queue, count);
        wait_until("both", || slow.step_count() + quick.step_count() == 2);
        for round in 0..4 {
            thread::sleep(Duration::from_millis(12));
            slow.delay.store(150, Ordering::SeqCst);
            slow.want();
            wait_until("the slow step is taken", || {
                !slow.pending.load(Ordering::SeqCst)
            });
            let start = Instant::now();
            let before = quick.step_count();
            quick.want();
            wait_until("the quick step", || quick.step_count() > before);
            let took = start.elapsed();
            assert!(took < Duration::from_millis(100), "round {round}: {took:?}");
            wait_until("the slow step ends", || slow.step_count() == round + 2);
        }
        queue.close();
        join(threads);
    }
}

#[test]
fn run_for_stops_at_its_budget_and_says_how_long_nothing_is_due() {
    let (_graph, _renderer, queue) = graph();
    let probes: Vec<_> = (0..5).map(|_| Probe::pending()).collect();
    for probe in &probes {
        probe.delay.store(5, Ordering::SeqCst);
        let _ = queue.add(Box::new(Work(Arc::clone(probe))));
    }
    let idle = queue.run_for(Duration::from_millis(1), |_, _| {});
    assert_eq!(idle, Duration::ZERO);
    let steps = || probes.iter().map(|probe| probe.step_count()).sum::<usize>();
    assert_eq!(steps(), 1);
    let idle = queue.run_for(HANG, |_, _| {});
    assert_eq!(steps(), 5);
    assert!(idle > Duration::from_secs(60), "{idle:?}");
}

#[test]
fn a_node_that_notifies_in_every_block_is_stepped() {
    let (mut graph, mut renderer, queue) = graph();
    let probe = Probe::pending();
    let node = Worker {
        probe: Arc::clone(&probe),
        notifies: false,
    };
    // Through a box, which passes the work and the readiness on.
    let boxed: Box<dyn Node<f32>> = Box::new(node);
    graph.add(NodeKey::new(1), boxed).unwrap();
    assert!(!graph.is_prepared(0));
    graph.commit().unwrap();
    drain(&queue);
    assert!(graph.is_prepared(0));
    assert!(!graph.is_prepared(1));

    let notifying = Probe::pending();
    let node = Worker {
        probe: Arc::clone(&notifying),
        notifies: true,
    };
    graph.add(NodeKey::new(2), node).unwrap();
    render(&mut renderer);
    graph.commit().unwrap();
    let (threads, _errors) = serve(&queue, 1);
    wait_until("it was asked", || notifying.step_count() == 1);
    let asked = notifying.ask_count();
    render(&mut renderer);
    wait_until("asked again", || notifying.ask_count() > asked);
    drop(graph);
    join(threads);
}

/// The drop of a work and the report of an error are code of the app: they may call back into the
/// queue.
#[test]
fn a_drop_and_a_report_that_call_back_do_not_deadlock() {
    let done = thread::spawn(|| {
        let (mut graph, mut renderer, queue) = graph();
        let calls = Arc::new(AtomicUsize::new(0));
        let call_back = |queue: WorkQueue| {
            let calls = Arc::clone(&calls);
            let on_drop: Box<dyn FnOnce() + Send> = Box::new(move || {
                let _ = queue.add(Box::new(Work(Arc::default())));
                queue.run_for(Duration::from_millis(1), |_, _| {});
                drop(queue.clone());
                calls.fetch_add(1, Ordering::SeqCst);
            });
            on_drop
        };
        let probes = [Probe::pending(), Probe::pending(), Probe::pending()];
        for (index, probe) in probes.iter().enumerate() {
            *probe.on_drop.lock().unwrap() = Some(call_back(queue.clone()));
            graph
                .add(NodeKey::new(index as u64), worker(probe))
                .unwrap();
        }
        graph.commit().unwrap();
        render(&mut renderer);
        drain(&queue);
        graph.remove(NodeKey::new(0)).unwrap();
        graph.commit().unwrap();
        render(&mut renderer);
        graph.reclaim();
        drain(&queue);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        probes[1].fails.store(true, Ordering::SeqCst);
        probes[1].want();
        thread::sleep(Duration::from_millis(15));
        let inner = queue.clone();
        queue.run_for(HANG, |_, _| {
            inner.run_for(Duration::from_millis(1), |_, _| {});
            inner.close();
        });
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    });
    wait_until("no deadlock", || done.is_finished());
    done.join().unwrap();
}

/// A work with a time of its own, which each notification moves on: it is done `QUIET` after the
/// last one.
struct Debounce {
    changed: Arc<Mutex<Instant>>,
    done: Arc<Mutex<Vec<Instant>>>,
    is_pending: bool,
    early: Arc<AtomicUsize>,
}

const QUIET: Duration = Duration::from_millis(200);

impl BackgroundWork for Debounce {
    fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
        let at = *self.changed.lock().unwrap() + QUIET;
        Due::After {
            wait: at.saturating_duration_since(Instant::now()),
            runs_out: None,
        }
    }

    fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
        let changed = *self.changed.lock().unwrap();
        if self.is_pending && changed.elapsed() >= QUIET {
            self.is_pending = false;
            self.done.lock().unwrap().push(Instant::now());
        } else if changed.elapsed() < QUIET / 2 {
            self.early.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }
}

/// An answer cannot push the wait back, but the step that comes too early does nothing and the
/// answers after it count anew.
#[test]
fn a_work_that_moves_its_time_on_is_stepped_again_at_the_later_one() {
    let (graph, _renderer, queue) = graph();
    let (threads, _errors) = serve(&queue, 1);
    let changed = Arc::new(Mutex::new(Instant::now()));
    let done = Arc::new(Mutex::new(Vec::new()));
    let early = Arc::new(AtomicUsize::new(0));
    let notifier = queue.add(Box::new(Debounce {
        early: Arc::clone(&early),
        changed: Arc::clone(&changed),
        done: Arc::clone(&done),
        is_pending: true,
    }));
    for _ in 0..10 {
        thread::sleep(QUIET / 4);
        *changed.lock().unwrap() = Instant::now();
        notifier.notify();
    }
    let last = *changed.lock().unwrap();
    wait_until("the step", || !done.lock().unwrap().is_empty());
    assert!(done.lock().unwrap()[0] >= last + QUIET);
    // The later answers did not push the first time back.
    assert!(early.load(Ordering::SeqCst) > 0);
    drop(graph);
    threads
        .into_iter()
        .for_each(|thread| thread.join().unwrap());
}

/// A node that takes the notifier in `prepare`, and notifies it in its first block.
struct Early {
    probe: Arc<Probe>,
}

struct EarlyProcessor {
    probe: Arc<Probe>,
    wake: Notifier,
    out: AudioOutput,
}

impl Node<f32> for Early {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        let processor = EarlyProcessor {
            probe: Arc::clone(&self.probe),
            wake: cx.notifier(),
            out,
        };
        Ok((declaration, Box::new(processor)))
    }

    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> {
        Some(Box::new(Work(Arc::clone(&self.probe))))
    }
}

impl Processor<f32> for EarlyProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.audio_output(self.out).plane_mut(0).fill(0.0);
        // Where the work was asked and had nothing to do, this is what brings a step.
        self.probe.pending.store(true, Ordering::SeqCst);
        self.wake.notify();
    }
}

#[test]
fn the_notifier_from_prepare_asks_the_work_of_its_node() {
    let (mut graph, mut renderer, queue) = graph();
    let (threads, _errors) = serve(&queue, 1);
    let probe = Arc::new(Probe::default());
    let other = Arc::new(Probe::default());
    graph
        .add(
            NodeKey::new(1),
            Early {
                probe: Arc::clone(&probe),
            },
        )
        .unwrap();
    let _ = queue.add(Box::new(Work(Arc::clone(&other))));
    graph.commit().unwrap();
    wait_until("both asked", || {
        probe.ask_count() > 0 && other.ask_count() > 0
    });
    let asked = other.ask_count();
    assert_eq!(probe.step_count(), 0);
    render(&mut renderer);
    wait_until("the step", || probe.step_count() == 1);
    assert_eq!(other.ask_count(), asked);
    drop(graph);
    threads
        .into_iter()
        .for_each(|thread| thread.join().unwrap());
}
