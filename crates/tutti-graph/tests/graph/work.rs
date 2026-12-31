//! The queue of background work: when work arrives, is asked, is stepped and is dropped.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, mpsc};
use std::task::{Context, Waker};
use std::thread;
use std::time::{Duration, Instant};

use crate::alloc_hook::call_at_allocation;
use tutti_graph::{
    AddError, AudioOutput, BackgroundWork, ChannelMap, CommitError, Declaration, Due, Graph, Io,
    Node, NodeKey, Notifier, PrepareContext, PrepareError, Processor, Readiness, Renderer, Samples,
    Seconds, WorkContext, WorkError, WorkQueue,
};

/// A guard against a hang, never a speed claim.
const HANG: Duration = Duration::from_secs(20);

/// What a test sees of one work, and tells it to do.
#[derive(Default)]
struct Probe {
    asks: AtomicUsize,
    /// How often it was asked when the last step began.
    asks_at_step: AtomicUsize,
    steps: Mutex<Vec<Instant>>,
    drops: AtomicUsize,
    /// Set for a step to be due at once, until the step is taken.
    pending: AtomicBool,
    /// How long until this one runs out, in milliseconds, of a pending step.
    runs_out: AtomicUsize,
    delay: AtomicUsize,
    /// The node is ready after more steps than this.
    steps_wanted: AtomicUsize,
    fails: AtomicBool,
    panics: AtomicBool,
    panics_in_due: AtomicBool,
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
        // Read before the ask is counted: a test that sets it once it sees the count must not
        // reach this answer.
        let pending = probe.pending.load(Ordering::SeqCst);
        probe.asks.fetch_add(1, Ordering::SeqCst);
        *probe.notifier.lock().unwrap() = Some(cx.notifier().clone());
        assert!(
            !probe.panics_in_due.load(Ordering::SeqCst),
            "a bug in the answer"
        );
        if probe.done.load(Ordering::SeqCst) {
            Due::Done
        } else if pending {
            let millis = probe.runs_out.load(Ordering::SeqCst);
            Due::Now {
                time_left: Seconds::new(millis as f64 / 1000.0),
            }
        } else {
            Due::After {
                wait: Duration::from_secs(3600),
                time_left: None,
            }
        }
    }

    fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
        let probe = &self.0;
        probe.pending.store(false, Ordering::SeqCst);
        probe
            .asks_at_step
            .store(probe.ask_count(), Ordering::SeqCst);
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
    fn is_ready(&self) -> bool {
        self.0.step_count() > self.0.steps_wanted.load(Ordering::SeqCst)
    }
}

fn graph() -> (Graph<f32>, Renderer<f32>, WorkQueue) {
    let parts = Graph::<f32>::builder().workers(0).build().unwrap();
    (parts.graph, parts.renderer, parts.work_queue)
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
                queue.run(|failure| {
                    let _ = sender.send((failure.key(), failure.error().to_string()));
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
        queue.run_for(Duration::from_millis(1), |_| {}) > Duration::ZERO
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
    assert_eq!(probe.drop_count(), 0, "not on the audio thread");
    drain(&queue);
    assert_eq!(probe.drop_count(), 1);
}

/// A commit built and dropped unsent starts and ends no work; the next commit does both.
#[test]
fn the_work_of_a_commit_dropped_unsent_waits_for_the_next_commit() {
    let (mut graph, mut renderer, queue) = graph();
    let (removed, added) = (Probe::pending(), Probe::pending());
    graph.add(NodeKey::new(1), worker(&removed)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer);
    drain(&queue);

    graph.remove(NodeKey::new(1)).unwrap();
    graph.add(NodeKey::new(2), worker(&added)).unwrap();
    drop(graph.prepare_commit().unwrap());
    render(&mut renderer);
    graph.reclaim();
    drain(&queue);
    assert_eq!((removed.drop_count(), added.ask_count()), (0, 0));

    graph.commit().unwrap();
    render(&mut renderer);
    drain(&queue);
    assert_eq!((removed.drop_count(), added.step_count()), (1, 1));
}

/// The drop of a work is code of the app, so the send leaves it to a call without a lock.
#[test]
fn a_send_keeps_the_work_that_a_closed_queue_refuses() {
    let (mut graph, _renderer, queue) = graph();
    let probe = Probe::pending();
    graph.add(NodeKey::new(1), worker(&probe)).unwrap();
    let prepared = graph.prepare_commit().unwrap();
    queue.close();
    prepared.send().unwrap();
    assert_eq!(probe.drop_count(), 0);
    // No step will come, so the node does not keep the graph waiting.
    assert!(graph.is_ready());
    graph.reclaim();
    assert_eq!(probe.drop_count(), 1);

    let probe = Probe::pending();
    graph.add(NodeKey::new(2), worker(&probe)).unwrap();
    graph.commit().unwrap();
    assert_eq!(probe.drop_count(), 1, "a commit drops it at once");
}

/// The commit that removed the node is never run: the work goes once the one that replaced it is.
#[test]
fn the_work_of_a_node_removed_by_a_replaced_commit_goes_once_the_replacing_one_runs() {
    let (mut graph, mut renderer, queue) = graph();
    let probe = Probe::pending();
    graph.add(NodeKey::new(1), worker(&probe)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer);
    drain(&queue);

    graph.remove(NodeKey::new(1)).unwrap();
    let removal = graph.commit().unwrap().generation;
    graph.add_output(NodeKey::new(2), ChannelMap::MONO).unwrap();
    assert_eq!(graph.commit().unwrap().replaced, Some(removal));
    graph.reclaim();
    drain(&queue);
    assert_eq!(probe.drop_count(), 0, "the node still plays");
    render(&mut renderer);
    drain(&queue);
    assert_eq!(probe.drop_count(), 1);
}

/// The commit that replaces is the one that removes the node: its work goes once that one runs.
#[test]
fn the_work_of_a_node_removed_by_a_replacing_commit_goes_once_it_runs() {
    let (mut graph, mut renderer, queue) = graph();
    let probe = Probe::pending();
    graph.add(NodeKey::new(1), worker(&probe)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer);
    drain(&queue);

    graph.add_output(NodeKey::new(2), ChannelMap::MONO).unwrap();
    let replaced = graph.commit().unwrap().generation;
    graph.remove(NodeKey::new(1)).unwrap();
    assert_eq!(graph.commit().unwrap().replaced, Some(replaced));
    drain(&queue);
    assert_eq!(probe.drop_count(), 0, "the node still plays");
    render(&mut renderer);
    graph.reclaim();
    drain(&queue);
    assert_eq!(probe.drop_count(), 1);
}

/// A node that was only in commits the renderer never took: its work goes with the commit that
/// replaces them without it, with no block rendered, and is not stepped after that.
#[test]
fn the_work_of_a_node_the_renderer_never_had_goes_with_the_replacing_commit() {
    for between in [0, 2] {
        let (mut graph, _renderer, queue) = graph();
        let probe = Probe::pending();
        graph.add(NodeKey::new(1), worker(&probe)).unwrap();
        graph.commit().unwrap();
        // Commits that replace one another and keep the node.
        for output in 0..between {
            graph
                .add_output(NodeKey::new(2 + output), ChannelMap::MONO)
                .unwrap();
            assert!(graph.commit().unwrap().replaced.is_some());
        }
        graph.remove(NodeKey::new(1)).unwrap();
        assert!(graph.commit().unwrap().replaced.is_some());
        drain(&queue);
        assert_eq!(
            (probe.drop_count(), probe.step_count()),
            (1, 0),
            "{between} between"
        );
    }
}

/// A node added in a commit that was replaced by one that keeps it is like any other once the
/// renderer has taken that one.
#[test]
fn the_work_of_a_node_that_both_commits_had_goes_once_a_later_one_runs() {
    let (mut graph, mut renderer, queue) = graph();
    let probe = Probe::pending();
    graph.add(NodeKey::new(1), worker(&probe)).unwrap();
    graph.commit().unwrap();
    graph.add_output(NodeKey::new(2), ChannelMap::MONO).unwrap();
    assert!(graph.commit().unwrap().replaced.is_some());
    render(&mut renderer);
    drain(&queue);

    graph.remove(NodeKey::new(1)).unwrap();
    assert!(graph.commit().unwrap().replaced.is_none());
    drain(&queue);
    assert_eq!(probe.drop_count(), 0, "the node still plays");
    render(&mut renderer);
    drain(&queue);
    assert_eq!(probe.drop_count(), 1);
}

/// The renderer takes the commit that added a node at every point of the commit that removes it:
/// the work goes at once only if that commit was replaced.
#[test]
fn the_work_of_a_node_outlives_a_commit_that_the_renderer_overtakes() {
    let (mut overtaken, mut at) = (0, 0);
    loop {
        let (mut graph, renderer, queue) = graph();
        let renderer = Rc::new(RefCell::new(renderer));
        let is_rendered = Rc::new(Cell::new(false));
        let probe = Probe::pending();
        graph.add(NodeKey::new(1), worker(&probe)).unwrap();
        graph.commit().unwrap();
        graph.remove(NodeKey::new(1)).unwrap();
        let within = {
            let (renderer, is_rendered) = (Rc::clone(&renderer), Rc::clone(&is_rendered));
            move || {
                render(&mut renderer.borrow_mut());
                is_rendered.set(true);
            }
        };
        let commit = call_at_allocation(at, within, || graph.commit().unwrap());
        if !is_rendered.get() {
            break;
        }
        drain(&queue);
        if commit.replaced.is_none() {
            overtaken += 1;
            assert_eq!(
                probe.drop_count(),
                0,
                "allocation {at}: the node still plays"
            );
            render(&mut renderer.borrow_mut());
            drain(&queue);
        }
        assert_eq!(probe.drop_count(), 1, "allocation {at}");
        at += 1;
    }
    assert!(overtaken > 5, "{overtaken} of {at}");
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
        // Or the ask that follows a step would see what is wanted, with no notification.
        wait_until("asked after the step", || {
            probe.ask_count() > probe.asks_at_step.load(Ordering::SeqCst)
        });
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
    let idle = queue.run_for(Duration::from_millis(1), |_| {});
    assert_eq!(idle, Duration::ZERO);
    let steps = || probes.iter().map(|probe| probe.step_count()).sum::<usize>();
    assert_eq!(steps(), 1);
    let idle = queue.run_for(HANG, |_| {});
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
    assert!(!graph.is_ready());
    graph.commit().unwrap();
    drain(&queue);
    assert!(graph.is_ready());
    // It answers anew at each question.
    probe.steps_wanted.store(1, Ordering::SeqCst);
    assert!(!graph.is_ready());
    probe.steps_wanted.store(0, Ordering::SeqCst);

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
                queue.run_for(Duration::from_millis(1), |_| {});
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
        queue.run_for(HANG, |_| {
            inner.run_for(Duration::from_millis(1), |_| {});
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
            time_left: None,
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
    let added = queue.add(Box::new(Debounce {
        early: Arc::clone(&early),
        changed: Arc::clone(&changed),
        done: Arc::clone(&done),
        is_pending: true,
    }));
    for _ in 0..10 {
        thread::sleep(QUIET / 4);
        *changed.lock().unwrap() = Instant::now();
        added.notifier().notify();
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
    /// Whether it asks inside a scope first, or itself first.
    scope_first: bool,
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
        // As a node does that prepares another inside it, and then asks itself too.
        let config = *cx.config();
        let wake = if self.scope_first {
            let inner = cx.scope(&config, |cx| cx.notifier());
            let _ = cx.notifier();
            inner
        } else {
            let outer = cx.notifier();
            let _ = cx.scope(&config, |cx| cx.notifier());
            outer
        };
        let processor = EarlyProcessor {
            probe: Arc::clone(&self.probe),
            wake,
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
    for scope_first in [true, false] {
        notifier_from_prepare(scope_first);
    }
}

fn notifier_from_prepare(scope_first: bool) {
    let (mut graph, mut renderer, queue) = graph();
    let (threads, _errors) = serve(&queue, 1);
    let probe = Arc::new(Probe::default());
    let other = Arc::new(Probe::default());
    graph
        .add(
            NodeKey::new(1),
            Early {
                probe: Arc::clone(&probe),
                scope_first,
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

#[test]
fn run_drops_the_work_of_a_removed_node_with_no_further_call() {
    let (mut graph, mut renderer, queue) = graph();
    let (threads, _errors) = serve(&queue, 1);
    let probe = Probe::pending();
    graph.add(NodeKey::new(1), worker(&probe)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer);
    wait_until("a step", || probe.step_count() == 1);
    graph.remove(NodeKey::new(1)).unwrap();
    graph.commit().unwrap();
    thread::sleep(Duration::from_millis(20));
    assert_eq!(probe.drop_count(), 0, "the node still plays");
    render(&mut renderer);
    wait_until("the drop", || probe.drop_count() == 1);
    drop(graph);
    join(threads);
}

/// `run_for` takes the ticker that a thread in `run` would wait on. That thread must get it back,
/// or nothing tells it of the next notification. The window is narrow, so this tries it often.
#[test]
fn run_beside_run_for_loses_no_notification() {
    let (graph, _renderer, queue) = graph();
    let (threads, _errors) = serve(&queue, 1);
    // Taken in turn, so that the one notified was not stepped within the last 10 ms.
    let probes: Vec<_> = (0..64).map(|_| Probe::pending()).collect();
    for probe in &probes {
        let _ = queue.add(Box::new(Work(Arc::clone(probe))));
    }
    wait_until("the first steps", || {
        probes.iter().all(|probe| probe.step_count() > 0)
    });
    for probe in &probes {
        probe.delay.store(1, Ordering::SeqCst);
    }
    for round in 0..2000 {
        if round % 200 == 0 {
            let panicking = Probe::pending();
            panicking.panics.store(true, Ordering::SeqCst);
            let _ = queue.add(Box::new(Work(panicking)));
        }
        // While `run` is busy with a step, `run_for` is called over and over, so that `run`
        // comes to look while the ticker is away.
        let busy = &probes[round % probes.len()];
        let steps = busy.step_count();
        busy.want();
        thread::sleep(Duration::from_micros(300));
        wait_until("the busy step", || {
            queue.run_for(Duration::ZERO, |_| {});
            busy.step_count() > steps
        });
        for _ in 0..round % 40 {
            queue.run_for(Duration::ZERO, |_| {});
        }
        // From here on only `run` serves.
        let probe = &probes[(round + 32) % probes.len()];
        let steps = probe.step_count();
        probe.want();
        wait_until("a step after run_for", || probe.step_count() > steps);
    }
    drop(graph);
    join(threads);
}

/// Says `Now` for as long as it lives.
struct Always(Arc<Probe>);

impl BackgroundWork for Always {
    fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
        Due::Now {
            time_left: Seconds::new(0.0),
        }
    }

    fn step(&mut self, cx: &mut WorkContext<'_>) -> Result<(), WorkError> {
        *self.0.notifier.lock().unwrap() = Some(cx.notifier().clone());
        self.0.steps.lock().unwrap().push(Instant::now());
        thread::sleep(Duration::from_micros(100));
        if self.0.fails.load(Ordering::SeqCst) {
            return Err(WorkError::new("the disk is gone"));
        }
        Ok(())
    }
}

/// Is due a while after each step, and never runs out.
struct Later(Arc<Probe>);

impl BackgroundWork for Later {
    fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
        Due::After {
            wait: Duration::from_millis(5),
            time_left: None,
        }
    }

    fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
        self.0.steps.lock().unwrap().push(Instant::now());
        Ok(())
    }
}

#[test]
fn a_step_whose_time_has_passed_is_not_kept_waiting_by_one_that_is_always_due() {
    let (graph, _renderer, queue) = graph();
    let (busy, later) = (Arc::new(Probe::default()), Arc::new(Probe::default()));
    let _ = queue.add(Box::new(Always(Arc::clone(&busy))));
    let _ = queue.add(Box::new(Later(Arc::clone(&later))));
    let (threads, _errors) = serve(&queue, 1);
    wait_until("the steps of the patient one", || later.step_count() >= 3);
    assert!(busy.step_count() > later.step_count());
    drop(graph);
    join(threads);
}

#[test]
fn a_failed_step_is_followed_by_nothing_for_ten_milliseconds() {
    let (graph, _renderer, queue) = graph();
    let probe = Arc::new(Probe::default());
    probe.fails.store(true, Ordering::SeqCst);
    let _ = queue.add(Box::new(Always(Arc::clone(&probe))));
    let (threads, errors) = serve(&queue, 1);
    wait_until("five steps", || probe.step_count() >= 5);
    // Notifications do not hurry it.
    for _ in 0..200 {
        probe.notify();
        thread::sleep(Duration::from_micros(200));
    }
    let steps = probe.steps.lock().unwrap().clone();
    for pair in steps.windows(2) {
        let gap = pair[1] - pair[0];
        assert!(gap >= Duration::from_millis(10), "{gap:?}");
    }
    assert!(errors.try_iter().count() >= 4);
    drop(graph);
    join(threads);
}

/// Calls the queue from `due`.
struct Adds(WorkQueue, Arc<Probe>);

impl BackgroundWork for Adds {
    fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
        let _ = self.0.add(Box::new(Work(Arc::clone(&self.1))));
        self.0.run_for(Duration::ZERO, |_| {});
        Due::Done
    }

    fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
        Ok(())
    }
}

#[test]
fn due_may_call_the_queue() {
    let done = thread::spawn(|| {
        let (graph, _renderer, queue) = graph();
        let probe = Probe::pending();
        let (threads, _errors) = serve(&queue, 1);
        let _ = queue.add(Box::new(Adds(queue.clone(), Arc::clone(&probe))));
        wait_until("the added work", || probe.step_count() == 1);
        drop(graph);
        join(threads);
    });
    wait_until("no deadlock", || done.is_finished());
    done.join().unwrap();
}

#[test]
fn a_node_whose_work_is_gone_is_ready() {
    for gone in ["a panic", "a closed queue"] {
        let (mut graph, _renderer, queue) = graph();
        let probe = Probe::pending();
        probe.panics.store(true, Ordering::SeqCst);
        graph.add(NodeKey::new(1), worker(&probe)).unwrap();
        // `Worker` is ready after more steps than this.
        probe.steps_wanted.store(5, Ordering::SeqCst);
        assert!(!graph.is_ready(), "{gone}");
        if gone == "a closed queue" {
            queue.close();
        }
        graph.commit().unwrap();
        drain(&queue);
        assert_eq!(probe.drop_count(), 1, "{gone}");
        assert!(graph.is_ready(), "{gone}");
    }
}

#[test]
fn a_graph_is_ready_when_every_node_is() {
    let (mut graph, _renderer, queue) = graph();
    let (stepped, waiting) = (Probe::pending(), Arc::new(Probe::default()));
    graph.add(NodeKey::new(1), worker(&stepped)).unwrap();
    graph.add(NodeKey::new(2), worker(&waiting)).unwrap();
    graph.commit().unwrap();
    drain(&queue);
    assert_eq!((stepped.step_count(), waiting.step_count()), (1, 0));
    assert!(!graph.is_ready());
    waiting.pending.store(true, Ordering::SeqCst);
    waiting.notify();
    thread::sleep(Duration::from_millis(15));
    drain(&queue);
    assert!(graph.is_ready());
}

#[test]
fn of_two_steps_that_run_out_together_the_one_served_longer_ago_is_first() {
    let (_graph, _renderer, queue) = graph();
    let (first, second) = (Arc::new(Probe::default()), Arc::new(Probe::default()));
    let _ = queue.add(Box::new(Work(Arc::clone(&first))));
    let _ = queue.add(Box::new(Work(Arc::clone(&second))));
    drain(&queue);
    // The one added later is stepped first.
    for probe in [&second, &first] {
        probe.want();
        drain(&queue);
        thread::sleep(Duration::from_millis(15));
    }
    first.want();
    second.want();
    drain(&queue);
    assert!(second.steps.lock().unwrap()[1] < first.steps.lock().unwrap()[1]);
}

/// Waits in its first `due` or its first `step` until the test lets it go.
struct Gated {
    in_due: bool,
    entered: Arc<AtomicBool>,
    gate: mpsc::Receiver<()>,
    steps: Arc<AtomicUsize>,
    waited: bool,
}

impl Gated {
    fn wait(&mut self) {
        if !std::mem::replace(&mut self.waited, true) {
            self.entered.store(true, Ordering::SeqCst);
            self.gate.recv_timeout(HANG).unwrap();
        }
    }
}

impl BackgroundWork for Gated {
    fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
        if self.in_due {
            self.wait();
        }
        if self.steps.load(Ordering::SeqCst) < 2 {
            Due::After {
                wait: Duration::from_millis(if self.in_due { 30 } else { 0 }),
                time_left: None,
            }
        } else {
            Due::Done
        }
    }

    fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
        if !self.in_due {
            self.wait();
        }
        self.steps.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// A thread in `run` sleeps while `run_for` asks or steps a work. What `run_for` leaves to be
/// done, that thread is told of.
#[test]
fn a_thread_in_run_hears_of_what_run_for_leaves() {
    for in_due in [false, true] {
        let (graph, _renderer, queue) = graph();
        let entered = Arc::new(AtomicBool::new(false));
        let steps = Arc::new(AtomicUsize::new(0));
        let (open, gate) = mpsc::channel();
        let _ = queue.add(Box::new(Gated {
            in_due,
            entered: Arc::clone(&entered),
            gate,
            steps: Arc::clone(&steps),
            waited: false,
        }));
        let serving = queue.clone();
        let other = thread::spawn(move || {
            serving.run_for(Duration::ZERO, |_| {});
        });
        wait_until("run_for has it", || entered.load(Ordering::SeqCst));
        let (threads, _errors) = serve(&queue, 1);
        thread::sleep(Duration::from_millis(20));
        open.send(()).unwrap();
        other.join().unwrap();
        wait_until("the steps of run", || steps.load(Ordering::SeqCst) == 2);
        drop(graph);
        join(threads);
    }
}

#[test]
fn a_work_added_by_hand_can_be_notified_and_cancelled() {
    let (_graph, _renderer, queue) = graph();
    let probe = Arc::new(Probe::default());
    let added = queue.add(Box::new(Work(Arc::clone(&probe))));
    drain(&queue);
    thread::sleep(Duration::from_millis(15));
    let asked = probe.ask_count();
    added.notifier().notify();
    drain(&queue);
    assert!(probe.ask_count() > asked);
    assert!(!added.is_finished());
    added.cancel();
    assert_eq!(probe.drop_count(), 0, "a thread that serves drops it");
    drain(&queue);
    assert_eq!(probe.drop_count(), 1);
    assert!(added.is_finished());
    queue.close();
    let late = queue.add(Box::new(Work(Arc::default())));
    assert!(late.is_finished());
}

#[test]
fn a_change_is_told_to_every_listener() {
    let (mut graph, mut renderer, queue) = graph();
    let (notifiers, _tick) = tutti_graph::Notifiers::new();
    let (closed, gone) = notifiers.notifier();
    drop(gone);
    graph.add_change_notifier(closed);
    let mut listeners = [(), ()].map(|()| {
        let (notifier, listener) = notifiers.notifier();
        graph.add_change_notifier(notifier);
        listener
    });
    let mut were_told = move || {
        notifiers.tick();
        let mut cx = Context::from_waker(Waker::noop());
        listeners
            .each_mut()
            .map(|listener| pin!(listener.notified()).poll(&mut cx).is_ready())
    };
    let probe = Probe::pending();
    graph.add(NodeKey::new(1), worker(&probe)).unwrap();
    graph.commit().unwrap();
    assert_eq!(were_told(), [false, false]);
    render(&mut renderer);
    assert_eq!(were_told(), [true, true], "the commit was taken");
    drain(&queue);
    assert_eq!(were_told(), [true, true], "a step was done");
    queue.close();
    assert_eq!(were_told(), [true, true], "the work is gone");
}

/// Panics when it is dropped.
struct Grudging;

impl Readiness for Grudging {
    fn is_ready(&self) -> bool {
        true
    }
}

impl Drop for Grudging {
    fn drop(&mut self) {
        panic!("a bug in the drop");
    }
}

/// A node that panics when asked for its work or readiness, or gives one that panics as it goes.
struct Faulty(&'static str);

impl Node<f32> for Faulty {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        let processor = WorkerProcessor {
            probe: Arc::default(),
            notifies: false,
            out,
        };
        Ok((declaration, Box::new(processor)))
    }

    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> {
        assert!(self.0 != "take_work", "a bug in take_work");
        None
    }

    fn readiness(&self) -> Option<Box<dyn Readiness>> {
        assert!(self.0 != "readiness", "a bug in readiness");
        (self.0 == "drop").then(|| Box::new(Grudging) as Box<dyn Readiness>)
    }
}

#[test]
fn a_node_that_panics_as_it_is_taken_apart_is_refused() {
    for what in ["take_work", "readiness"] {
        let (mut graph, _renderer, _queue) = graph();
        let error = graph.add(NodeKey::new(1), Faulty(what)).unwrap_err();
        assert!(
            matches!(error, AddError::Prepare(PrepareError::Panicked, _)),
            "{what}: {error:?}"
        );
        assert!(graph.topology().declaration(NodeKey::new(1)).is_none());
        graph.add(NodeKey::new(1), Faulty("nothing")).unwrap();
        graph.commit().unwrap();
    }
}

#[test]
fn a_panic_as_a_removed_node_is_dropped_leaves_the_removal_to_be_sent() {
    let (mut graph, mut renderer, _queue) = graph();
    graph.add(NodeKey::new(1), Faulty("drop")).unwrap();
    let added = graph.commit().unwrap().generation;
    render(&mut renderer);
    graph.remove(NodeKey::new(1)).unwrap();
    assert_ne!(graph.commit().unwrap().generation, added);
}

/// A thread that always has a step to take never waits, and still hears of the others.
#[test]
fn a_thread_that_is_never_idle_still_hears_of_notifications() {
    for threads_count in [1, 2] {
        let (graph, _renderer, queue) = graph();
        let busy = Arc::new(Probe::default());
        let notified = Arc::new(Probe::default());
        let _ = queue.add(Box::new(Work(Arc::clone(&notified))));
        drain(&queue);
        // A step that keeps the other thread away until the test lets it go.
        let entered = Arc::new(AtomicBool::new(false));
        let (open, gate) = mpsc::channel();
        if threads_count == 2 {
            let _ = queue.add(Box::new(Gated {
                in_due: false,
                entered: Arc::clone(&entered),
                gate,
                steps: Arc::new(AtomicUsize::new(0)),
                waited: false,
            }));
        }
        let (threads, _errors) = serve(&queue, threads_count);
        if threads_count == 2 {
            wait_until("the long step", || entered.load(Ordering::SeqCst));
        }
        let _ = queue.add(Box::new(Always(Arc::clone(&busy))));
        wait_until("the busy steps", || busy.step_count() > 2);
        notified.want();
        wait_until("the notified step", || notified.step_count() == 1);
        let _ = open.send(());
        drop(graph);
        join(threads);
    }
}

#[test]
fn no_step_of_a_work_starts_once_it_is_cancelled() {
    let (_graph, _renderer, queue) = graph();
    let cancelled = Probe::pending();
    let added = queue.add(Box::new(Work(Arc::clone(&cancelled))));
    let panicking = Arc::new(Probe::default());
    panicking.panics_in_due.store(true, Ordering::SeqCst);
    let _ = queue.add(Box::new(Work(panicking)));
    // The panic is reported between the answers and the choice of a step.
    queue.run_for(Duration::from_millis(1), |_| added.cancel());
    drain(&queue);
    assert_eq!((cancelled.step_count(), cancelled.drop_count()), (0, 1));
}

#[test]
fn cancel_wakes_an_idle_thread_which_drops_the_work() {
    let (graph, _renderer, queue) = graph();
    let probe = Probe::pending();
    let added = queue.add(Box::new(Work(Arc::clone(&probe))));
    let (threads, _errors) = serve(&queue, 1);
    wait_until("a step", || probe.step_count() == 1);
    thread::sleep(Duration::from_millis(20));
    added.cancel();
    wait_until("the drop", || probe.drop_count() == 1);
    drop(graph);
    join(threads);
}

#[test]
fn a_dropped_renderer_lets_the_work_of_removed_nodes_go() {
    for is_sent_first in [false, true] {
        let (mut graph, mut renderer, queue) = graph();
        let (removed, kept) = (Probe::pending(), Probe::pending());
        graph.add(NodeKey::new(1), worker(&removed)).unwrap();
        graph.add(NodeKey::new(2), worker(&kept)).unwrap();
        graph.commit().unwrap();
        render(&mut renderer);
        drain(&queue);
        graph.remove(NodeKey::new(1)).unwrap();
        if is_sent_first {
            // Sent, and never taken: a later commit finds the renderer gone.
            graph.commit().unwrap();
            drop(renderer);
            graph.add_output(NodeKey::new(3), ChannelMap::MONO).unwrap();
        } else {
            drop(renderer);
        }
        assert!(matches!(graph.commit(), Err(CommitError::Disconnected)));
        drain(&queue);
        assert_eq!((removed.drop_count(), kept.drop_count()), (1, 0));
    }
}

/// Answers `After` a short while once, and from then on `Now`, running out in a long while.
struct Turns(Arc<Probe>);

impl BackgroundWork for Turns {
    fn due(&mut self, cx: &mut WorkContext<'_>) -> Due {
        *self.0.notifier.lock().unwrap() = Some(cx.notifier().clone());
        if self.0.asks.fetch_add(1, Ordering::SeqCst) == 0 {
            Due::After {
                wait: Duration::from_millis(5),
                time_left: None,
            }
        } else {
            Due::Now {
                time_left: Seconds::new(3600.0),
            }
        }
    }

    fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
        self.0.steps.lock().unwrap().push(Instant::now());
        Ok(())
    }
}

#[test]
fn only_a_step_waiting_for_its_time_ages() {
    let (graph, _renderer, queue) = graph();
    let (patient, busy) = (Arc::new(Probe::default()), Arc::new(Probe::default()));
    let _ = queue.add(Box::new(Turns(Arc::clone(&patient))));
    // Asked, and told to wait.
    assert!(queue.run_for(Duration::ZERO, |_| {}) > Duration::ZERO);
    patient.notify();
    let _ = queue.add(Box::new(Always(Arc::clone(&busy))));
    let (threads, _errors) = serve(&queue, 1);
    wait_until("steps for a while", || {
        busy.steps
            .lock()
            .unwrap()
            .first()
            .is_some_and(|first| first.elapsed() > Duration::from_millis(300))
    });
    assert_eq!(patient.step_count(), 0);
    drop(graph);
    join(threads);
}

#[test]
fn a_slow_drop_on_one_thread_leaves_the_others_their_notifications() {
    let (mut graph, mut renderer, queue) = graph();
    let (removed, other) = (Probe::pending(), Arc::new(Probe::default()));
    let entered = Arc::new(AtomicBool::new(false));
    let (open, gate) = mpsc::channel::<()>();
    let inside = Arc::clone(&entered);
    *removed.on_drop.lock().unwrap() = Some(Box::new(move || {
        inside.store(true, Ordering::SeqCst);
        let _ = gate.recv_timeout(2 * HANG);
    }));
    graph.add(NodeKey::new(1), worker(&removed)).unwrap();
    let _ = queue.add(Box::new(Work(Arc::clone(&other))));
    graph.commit().unwrap();
    render(&mut renderer);
    let (threads, _errors) = serve(&queue, 2);
    wait_until("both asked", || {
        removed.step_count() == 1 && other.ask_count() > 0
    });
    graph.remove(NodeKey::new(1)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer);
    wait_until("the drop", || entered.load(Ordering::SeqCst));
    // Time for the other thread to have gone to sleep.
    thread::sleep(Duration::from_millis(20));
    other.want();
    wait_until("a step while the drop goes on", || other.step_count() == 1);
    open.send(()).unwrap();
    drop(graph);
    join(threads);
}

/// The one look that finds the removed work also finds the other one to be asked.
#[test]
fn a_slow_drop_does_not_hold_up_a_work_found_in_the_same_look() {
    let (mut graph, mut renderer, queue) = graph();
    let (removed, other) = (Probe::pending(), Arc::new(Probe::default()));
    let (open, gate) = mpsc::channel::<()>();
    *removed.on_drop.lock().unwrap() = Some(Box::new(move || {
        let _ = gate.recv_timeout(2 * HANG);
    }));
    graph.add(NodeKey::new(1), worker(&removed)).unwrap();
    let _ = queue.add(Box::new(Work(Arc::clone(&other))));
    graph.commit().unwrap();
    render(&mut renderer);
    drain(&queue);
    graph.remove(NodeKey::new(1)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer);
    other.want();
    let (threads, _errors) = serve(&queue, 2);
    wait_until("a step while the drop goes on", || other.step_count() == 1);
    open.send(()).unwrap();
    drop(graph);
    join(threads);
}

#[test]
fn a_commit_that_finds_the_renderer_gone_wakes_an_idle_thread() {
    let (mut graph, mut renderer, queue) = graph();
    let probe = Probe::pending();
    graph.add(NodeKey::new(1), worker(&probe)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer);
    let (threads, _errors) = serve(&queue, 1);
    wait_until("a step", || probe.step_count() == 1);
    graph.remove(NodeKey::new(1)).unwrap();
    drop(renderer);
    thread::sleep(Duration::from_millis(20));
    assert!(matches!(graph.commit(), Err(CommitError::Disconnected)));
    wait_until("the drop", || probe.drop_count() == 1);
    drop(graph);
    join(threads);
}

/// A transaction that makes the edits of `edit` and then fails.
fn edit_and_undo(graph: &mut Graph<f32>, edit: impl FnOnce(&mut Graph<f32>)) {
    let result: Result<(), ()> = graph.transaction(|graph| {
        edit(graph);
        Err(())
    });
    assert_eq!(result, Err(()));
}

#[test]
fn a_failed_transaction_keeps_the_work_and_readiness_of_a_removed_node() {
    let (mut graph, mut renderer, queue) = graph();
    let (old, new) = (Probe::pending(), Probe::pending());
    // Never ready.
    old.steps_wanted.store(usize::MAX, Ordering::SeqCst);
    graph.add(NodeKey::new(1), worker(&old)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer);
    drain(&queue);

    edit_and_undo(&mut graph, |graph| {
        graph.remove(NodeKey::new(1)).unwrap();
        assert!(graph.is_ready(), "a removed node is not waited for");
        graph.add(NodeKey::new(1), worker(&new)).unwrap();
    });

    // What was added is dropped, and no thread has seen its work.
    assert_eq!((new.drop_count(), new.ask_count()), (1, 0));
    assert_eq!(old.drop_count(), 0);
    assert!(!graph.is_ready(), "the node is waited for again");

    // The next commit takes nothing from it.
    graph.add_output(NodeKey::new(2), ChannelMap::MONO).unwrap();
    graph.commit().unwrap();
    render(&mut renderer);
    old.want();
    // A notification right after a step is answered a little later.
    wait_until("the second step", || {
        drain(&queue);
        old.step_count() == 2
    });
    assert_eq!(old.drop_count(), 0);
}

#[test]
fn a_failed_transaction_brings_back_work_that_no_commit_has_sent() {
    let (mut graph, mut renderer, queue) = graph();
    let probe = Probe::pending();
    probe.steps_wanted.store(1, Ordering::SeqCst);
    let notifying = Worker {
        probe: Arc::clone(&probe),
        notifies: true,
    };
    graph.add(NodeKey::new(1), notifying).unwrap();
    edit_and_undo(&mut graph, |graph| {
        graph.remove(NodeKey::new(1)).unwrap();
    });
    assert_eq!(probe.drop_count(), 0);
    assert!(!graph.is_ready(), "its readiness is back");

    graph.commit().unwrap();
    drain(&queue);
    assert_eq!(probe.step_count(), 1);
    // Its processor's notifications reach it.
    probe.pending.store(true, Ordering::SeqCst);
    wait_until("the notified step", || {
        render(&mut renderer);
        drain(&queue);
        probe.step_count() == 2
    });
}

#[test]
fn the_commit_drops_the_work_that_was_removed_before_a_failed_transaction() {
    let (mut graph, mut renderer, queue) = graph();
    let (old, new) = (Probe::pending(), Probe::pending());
    graph.add(NodeKey::new(1), worker(&old)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer);
    drain(&queue);
    // Removed, and the key used again, before the transaction.
    graph.remove(NodeKey::new(1)).unwrap();
    graph.add(NodeKey::new(1), worker(&new)).unwrap();
    edit_and_undo(&mut graph, |graph| {
        graph.remove(NodeKey::new(1)).unwrap();
    });
    graph.commit().unwrap();
    render(&mut renderer);
    drain(&queue);
    assert_eq!((old.drop_count(), new.drop_count()), (1, 0));
}

#[test]
fn the_commit_drops_the_work_removed_in_a_kept_transaction() {
    let (mut graph, mut renderer, queue) = graph();
    let probes = [Probe::pending(), Probe::pending()];
    for (number, probe) in (1..).zip(&probes) {
        graph.add(NodeKey::new(number), worker(probe)).unwrap();
    }
    graph.commit().unwrap();
    render(&mut renderer);
    drain(&queue);
    let kept: Result<(), ()> = graph.transaction(|graph| {
        graph.remove(NodeKey::new(1)).unwrap();
        edit_and_undo(graph, |graph| {
            graph.remove(NodeKey::new(2)).unwrap();
        });
        Ok(())
    });
    assert_eq!(kept, Ok(()));
    graph.commit().unwrap();
    render(&mut renderer);
    drain(&queue);
    assert_eq!(probes.each_ref().map(|probe| probe.drop_count()), [1, 0]);
}

#[test]
fn a_failed_transaction_asks_the_work_of_a_restored_node_again() {
    let (mut graph, mut renderer, queue) = graph();
    let probes = [Probe::pending(), Probe::pending()];
    for (number, probe) in (1..).zip(&probes) {
        graph.add(NodeKey::new(number), worker(probe)).unwrap();
    }
    graph.commit().unwrap();
    render(&mut renderer);
    drain(&queue);
    let asked = probes.each_ref().map(|probe| probe.ask_count());
    edit_and_undo(&mut graph, |graph| {
        for number in [1, 2] {
            graph.remove(NodeKey::new(number)).unwrap();
        }
        drain(&queue);
        assert_eq!(probes.each_ref().map(|probe| probe.ask_count()), asked);
    });
    // A notification right after a step is answered a little later.
    wait_until("both works are asked again", || {
        drain(&queue);
        probes.each_ref().map(|probe| probe.ask_count()) == asked.map(|count| count + 1)
    });
}

#[test]
fn a_removed_node_keeps_its_readiness_until_the_transaction_ends() {
    let (mut graph, mut renderer, _queue) = graph();
    // The node, its work and its readiness each hold the probe.
    let probe = Probe::pending();
    graph.add(NodeKey::new(1), worker(&probe)).unwrap();
    graph.commit().unwrap();
    render(&mut renderer);
    let holder_count = Arc::strong_count(&probe);
    let kept: Result<(), ()> = graph.transaction(|graph| {
        graph.remove(NodeKey::new(1)).unwrap();
        assert_eq!(Arc::strong_count(&probe), holder_count);
        Ok(())
    });
    assert_eq!(kept, Ok(()));
    assert_eq!(Arc::strong_count(&probe), holder_count - 1);
}

#[test]
fn a_panic_as_a_node_is_dropped_by_a_transaction_is_caught() {
    let (mut graph, _renderer, _queue) = graph();
    // By a failed one, of what it added.
    edit_and_undo(&mut graph, |graph| {
        graph.add(NodeKey::new(1), Faulty("drop")).unwrap();
        graph.add(NodeKey::new(2), Faulty("drop")).unwrap();
    });
    assert!(graph.topology().declaration(NodeKey::new(1)).is_none());
    // By a kept one, of what it removed.
    graph.add(NodeKey::new(1), Faulty("drop")).unwrap();
    let kept: Result<(), ()> = graph.transaction(|graph| {
        graph.remove(NodeKey::new(1)).unwrap();
        Ok(())
    });
    assert_eq!(kept, Ok(()));
    // While the closure's own panic is on its way.
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        graph.transaction(|graph| -> Result<(), ()> {
            graph.add(NodeKey::new(3), Faulty("drop")).unwrap();
            panic!("half way");
        })
    }));
    assert!(panicked.is_err());
    assert!(graph.topology().declaration(NodeKey::new(3)).is_none());
}

/// A readiness that the graph still keeps is dropped with the graph.
#[test]
fn a_panic_as_a_readiness_drops_with_the_graph_is_caught() {
    let (mut graph, mut renderer, _queue) = graph();
    graph.add(NodeKey::new(1), Faulty("drop")).unwrap();
    graph.commit().unwrap();
    render(&mut renderer);
    drop(graph);
}

/// A queue with no graph serves what is added to it until it is closed.
#[test]
fn a_queue_with_no_graph_serves_added_work_until_closed() {
    let queue = WorkQueue::new();
    let probe = Probe::pending();
    let worker = queue.clone();
    let thread = thread::spawn(move || worker.run(|failure| panic!("{}", failure.error())));
    let _ = queue.add(Box::new(Work(Arc::clone(&probe))));
    wait_until("the step", || probe.step_count() == 1);
    assert_eq!(probe.drop_count(), 0);
    queue.close();
    thread.join().unwrap();
    assert_eq!(probe.drop_count(), 1);
}

/// With no graph, only the clones keep the work of a queue.
#[test]
fn the_last_clone_of_a_queue_with_no_graph_takes_the_work_with_it() {
    let queue = WorkQueue::default();
    let other = queue.clone();
    let probe = Probe::pending();
    let _ = queue.add(Box::new(Work(Arc::clone(&probe))));
    drop(queue);
    other.run_for(HANG, |failure| panic!("{}", failure.error()));
    assert_eq!((probe.step_count(), probe.drop_count()), (1, 0));
    drop(other);
    assert_eq!(probe.drop_count(), 1);
}
