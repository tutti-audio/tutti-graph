//! The errors a node reports with its `ErrorReporter`, outside its work.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use tutti_graph::{
    AudioOutput, BackgroundWork, ChannelMap, Declaration, Due, ErrorReporter, Graph, Io, Node,
    NodeKey, PrepareContext, PrepareError, Processor, Renderer, Samples, Seconds, WorkContext,
    WorkError, WorkFailure, WorkQueue,
};

/// A guard against a hang, never a speed claim.
const HANG: Duration = Duration::from_secs(20);

/// How often the threads race.
const ROUNDS: usize = 500;

/// Where a test finds the reporter of the node that was prepared last.
type KeptReporter = Arc<Mutex<Option<ErrorReporter>>>;

/// A node that asks for a reporter, and reports each block it renders.
struct ReportingNode {
    kept_reporter: KeptReporter,
}

struct ReportingProcessor {
    reporter: ErrorReporter,
    blocks: usize,
    out: AudioOutput,
}

impl Node<f32> for ReportingNode {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        let reporter = cx.error_reporter();
        *self.kept_reporter.lock().unwrap() = Some(reporter.clone());
        let processor = ReportingProcessor {
            reporter,
            blocks: 0,
            out,
        };
        Ok((declaration, Box::new(processor)))
    }
}

impl Processor<f32> for ReportingProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.audio_output(self.out).plane_mut(0).fill(0.0);
        self.blocks += 1;
        // An offline graph, whose render may allocate and lock.
        self.reporter
            .report(WorkError::new(format!("block {}", self.blocks)));
    }
}

fn graph() -> (Graph<f32>, Renderer<f32>, WorkQueue) {
    let parts = Graph::<f32>::builder().workers(0).build().unwrap();
    (parts.graph, parts.renderer, parts.work_queue)
}

/// Adds a node under `key`, and returns its reporter.
fn add(graph: &mut Graph<f32>, key: u64) -> ErrorReporter {
    let kept_reporter = KeptReporter::default();
    let node = ReportingNode {
        kept_reporter: Arc::clone(&kept_reporter),
    };
    graph.add(NodeKey::new(key), node).unwrap();
    let reporter = kept_reporter.lock().unwrap().take();
    reporter.expect("prepare asked for one")
}

fn report(reporter: &ErrorReporter, message: &str) {
    reporter.report(WorkError::new(message.to_owned()));
}

/// Takes what the queue has to report on this thread.
fn served(queue: &WorkQueue) -> Vec<(u64, String)> {
    let mut errors = Vec::new();
    let _ = queue.run_for(Duration::from_millis(1), |failure| {
        let key = failure.key().expect("a node's");
        errors.push((key.get(), failure.error().to_string()));
    });
    errors
}

fn owned(errors: &[(u64, &str)]) -> Vec<(u64, String)> {
    errors
        .iter()
        .map(|&(key, message)| (key, message.to_owned()))
        .collect()
}

#[test]
fn what_a_processor_reports_comes_in_order_with_the_key_of_its_node() {
    let (mut graph, mut renderer, queue) = graph();
    add(&mut graph, 7);
    graph.commit().unwrap();
    assert_eq!(served(&queue), []);
    for _ in 0..3 {
        renderer.render(Samples::new(64), |_, _, _| {});
    }
    assert_eq!(
        served(&queue),
        owned(&[(7, "block 1"), (7, "block 2"), (7, "block 3")])
    );
    assert_eq!(served(&queue), []);
}

#[test]
fn only_the_first_eight_errors_of_a_node_wait() {
    let (mut graph, _renderer, queue) = graph();
    let reporter = add(&mut graph, 1);
    let other = add(&mut graph, 2);
    for n in 0..100 {
        report(&reporter, &n.to_string());
    }
    report(&other, "one");
    let mut expected: Vec<_> = (0..8).map(|n| (1, n.to_string())).collect();
    expected.push((2, "one".to_owned()));
    assert_eq!(served(&queue), expected);
    report(&reporter, "after they are taken");
    assert_eq!(served(&queue), owned(&[(1, "after they are taken")]));
}

#[test]
fn nothing_of_a_removed_node_is_reported() {
    for is_committed in [false, true] {
        let (mut graph, _renderer, queue) = graph();
        let removed = add(&mut graph, 1);
        let kept = add(&mut graph, 2);
        if is_committed {
            graph.commit().unwrap();
        }
        report(&removed, "waits at the removal");
        report(&kept, "of another node");
        graph.remove(NodeKey::new(1)).unwrap();
        // The key means the new node now.
        let new = add(&mut graph, 1);
        report(&removed, "after the removal");
        report(&new, "of the new node");
        assert_eq!(
            served(&queue),
            owned(&[(2, "of another node"), (1, "of the new node")])
        );
    }
}

#[test]
fn an_undone_removal_reports_as_before() {
    let (mut graph, _renderer, queue) = graph();
    let reporter = add(&mut graph, 1);
    report(&reporter, "before");
    let result: Result<(), ()> = graph.transaction(|graph| {
        let inner: Result<(), ()> = graph.transaction(|graph| {
            graph.remove(NodeKey::new(1)).unwrap();
            add(graph, 1);
            Ok(())
        });
        inner?;
        // It may still be undone.
        assert_eq!(served(&queue), owned(&[(1, "before")]));
        report(&reporter, "removed for now");
        Err(())
    });
    assert_eq!(result, Err(()));
    report(&reporter, "after");
    assert_eq!(
        served(&queue),
        owned(&[(1, "removed for now"), (1, "after")])
    );
}

#[test]
fn a_node_of_an_undone_transaction_reports_nothing() {
    let (mut graph, _renderer, queue) = graph();
    let kept = add(&mut graph, 1);
    let mut undone = Vec::new();
    let result: Result<(), ()> = graph.transaction(|graph| {
        // Of a node that was there, the errors are no part of the transaction.
        report(&kept, "inside");
        undone.push(add(graph, 2));
        // Kept by the inner transaction, undone with the outer one.
        let inner: Result<(), ()> = graph.transaction(|graph| {
            undone.push(add(graph, 3));
            Ok(())
        });
        inner?;
        // Added and removed again.
        undone.push(add(graph, 4));
        graph.remove(NodeKey::new(4)).unwrap();
        for reporter in &undone {
            report(reporter, "undone");
        }
        Err(())
    });
    assert_eq!(result, Err(()));
    for reporter in &undone {
        report(reporter, "later");
    }
    assert_eq!(served(&queue), owned(&[(1, "inside")]));
}

#[test]
fn a_node_of_a_kept_transaction_reports_once_it_is_kept() {
    let (mut graph, _renderer, queue) = graph();
    let result: Result<(), ()> = graph.transaction(|graph| {
        let inner: Result<(), ()> = graph.transaction(|graph| {
            report(&add(graph, 1), "inner");
            Ok(())
        });
        inner?;
        report(&add(graph, 2), "added and removed");
        graph.remove(NodeKey::new(2)).unwrap();
        report(&add(graph, 3), "kept");
        assert_eq!(served(&queue), [], "it may still be undone");
        Ok(())
    });
    assert_eq!(result, Ok(()));
    assert_eq!(served(&queue), owned(&[(1, "inner"), (3, "kept")]));
    // A removal that the transaction keeps.
    let reporter = add(&mut graph, 4);
    report(&reporter, "waits");
    let result: Result<(), ()> = graph.transaction(|graph| {
        graph.remove(NodeKey::new(4)).unwrap();
        Ok(())
    });
    assert_eq!(result, Ok(()));
    report(&reporter, "later");
    assert_eq!(served(&queue), []);
}

#[test]
fn a_report_wakes_a_thread_in_run() {
    let (mut graph, _renderer, queue) = graph();
    let reporter = add(&mut graph, 3);
    let (sender, errors) = mpsc::channel();
    let thread = thread::spawn({
        let queue = queue.clone();
        move || {
            queue.run(|failure| {
                let _ = sender.send((failure.key(), failure.error().to_string()));
            });
        }
    });
    for message in ["first", "second"] {
        // Long enough for the thread to wait, mostly.
        thread::sleep(Duration::from_millis(20));
        report(&reporter, message);
        let (key, error) = errors.recv_timeout(HANG).expect("the report wakes it");
        assert_eq!((key, error.as_str()), (Some(NodeKey::new(3)), message));
    }
    queue.close();
    thread.join().unwrap();
}

/// An error that counts its drop.
#[derive(Debug)]
struct PanickingDropError(Arc<AtomicUsize>);

impl std::fmt::Display for PanickingDropError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("counted")
    }
}

impl std::error::Error for PanickingDropError {}

impl Drop for PanickingDropError {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("a bug in the drop of an error");
    }
}

/// The drop of an error is code of the app. Its panic gets out neither of the reporter, which
/// drops the oldest, nor of the queue, nor of whoever else drops a `WorkError`.
#[test]
fn an_error_whose_drop_panics_is_dropped_all_the_same() {
    let drops = Arc::new(AtomicUsize::new(0));
    let error = || WorkError::new(PanickingDropError(Arc::clone(&drops)));
    drop(error());
    assert_eq!(drops.load(Ordering::SeqCst), 1);

    let (mut graph, _renderer, queue) = graph();
    let reporter = add(&mut graph, 1);
    for _ in 0..10 {
        reporter.report(error());
    }
    assert_eq!(
        drops.load(Ordering::SeqCst),
        3,
        "the two that found no room"
    );
    // A report that panics drops the error while the panic unwinds, and the others still come.
    let mut reports = 0;
    let _ = queue.run_for(Duration::from_millis(1), |_failure| {
        reports += 1;
        assert!(reports > 1, "a bug in the report");
    });
    assert_eq!((reports, drops.load(Ordering::SeqCst)), (8, 11));

    // Where nobody takes it, an error goes with the queue and the last who could report it.
    reporter.report(error());
    drop((reporter, graph, _renderer, queue));
    assert_eq!(drops.load(Ordering::SeqCst), 12);
}

/// A work whose answer reports and closes the queue, so that `run` finds it closed right after.
struct ReportsThenCloses(ErrorReporter, WorkQueue);

impl BackgroundWork for ReportsThenCloses {
    fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
        report(&self.0, "the last");
        self.1.close();
        Due::Done
    }

    fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
        Ok(())
    }
}

#[test]
fn what_is_reported_before_the_queue_closes_is_given_by_run() {
    let run = |queue: &WorkQueue| {
        let mut errors = Vec::new();
        queue.run(|failure| errors.push(failure.error().to_string()));
        errors
    };
    // The graph is dropped before a thread comes to serve.
    let (mut dropped, _renderer, queue) = graph();
    report(&add(&mut dropped, 1), "before the drop");
    drop(dropped);
    assert_eq!(run(&queue), ["before the drop"]);

    let (mut graph, _renderer, queue) = graph();
    let reporter = add(&mut graph, 1);
    let _ = queue.add(Box::new(ReportsThenCloses(reporter, queue.clone())));
    assert_eq!(run(&queue), ["the last"]);
}

/// Several threads report while several serve. No node reports more than may wait, so every error
/// comes, each node's in order, with no call but `run`.
#[test]
fn errors_from_many_threads_come_in_order_and_none_is_left_waiting() {
    for round in 0..ROUNDS {
        let (mut graph, _renderer, queue) = graph();
        let reporters: Vec<_> = (0..4).map(|key| add(&mut graph, key)).collect();
        let last_seen: Arc<[AtomicUsize; 4]> = Arc::default();
        let is_out_of_order = Arc::new(AtomicBool::new(false));
        let servers: Vec<_> = (0..3)
            .map(|_| {
                let queue = queue.clone();
                let (last_seen, is_out_of_order) = (last_seen.clone(), is_out_of_order.clone());
                thread::spawn(move || {
                    queue.run(|failure| {
                        let key = failure.key().expect("a node's").get();
                        let node = usize::try_from(key).unwrap();
                        let n: usize = failure.error().to_string().parse().unwrap();
                        // Room for another thread to overtake, were it let.
                        thread::yield_now();
                        if last_seen[node].swap(n, Ordering::SeqCst) != n - 1 {
                            is_out_of_order.store(true, Ordering::SeqCst);
                        }
                    });
                })
            })
            .collect();
        let talkers: Vec<_> = reporters
            .into_iter()
            .map(|reporter| {
                thread::spawn(move || {
                    for n in 1..=8 {
                        report(&reporter, &n.to_string());
                        thread::yield_now();
                    }
                })
            })
            .collect();
        for talker in talkers {
            talker.join().unwrap();
        }
        let start = Instant::now();
        while last_seen.iter().any(|n| n.load(Ordering::SeqCst) != 8) {
            assert!(start.elapsed() < HANG, "round {round}: left waiting");
            thread::yield_now();
        }
        queue.close();
        for server in servers {
            server.join().unwrap();
        }
        assert!(!is_out_of_order.load(Ordering::SeqCst), "round {round}");
    }
}

#[test]
fn a_work_error_shows_its_name_and_its_source() {
    let error = WorkError::new("gone").with_name("kick.wav");
    assert_eq!(
        format!("{error:?}"),
        r#"WorkError { name: Some("kick.wav"), source: "gone" }"#
    );
}

/// Where the work of a `Failing` node fails.
#[derive(Clone, Copy, PartialEq)]
enum FailsAs {
    StepError,
    StepPanic,
    AnswerPanic,
}

/// A node whose work blocks, as a read can, and then fails.
struct Failing {
    fails_as: FailsAs,
    /// Told when the work blocks, and what lets it go on.
    gate: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
}

struct FailingWork {
    fails_as: FailsAs,
    entered: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
}

struct Silent;

impl Processor<f32> for Silent {
    fn process(&mut self, _: &mut Io<'_, '_, f32>) {}
}

impl Node<f32> for Failing {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        Ok((Declaration::new(), Box::new(Silent)))
    }

    fn take_work(&mut self) -> Option<Box<dyn BackgroundWork>> {
        let (entered, release) = self.gate.take()?;
        Some(Box::new(FailingWork {
            fails_as: self.fails_as,
            entered,
            release,
        }))
    }
}

impl FailingWork {
    fn block(&self) {
        self.entered.send(()).unwrap();
        self.release.recv_timeout(HANG).expect("it is let go on");
    }
}

impl BackgroundWork for FailingWork {
    fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
        if self.fails_as == FailsAs::AnswerPanic {
            self.block();
            panic!("a bug in the answer");
        }
        Due::Now {
            time_left: Seconds::new(1.0),
        }
    }

    fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
        self.block();
        assert!(self.fails_as != FailsAs::StepPanic, "a bug in the step");
        Err(WorkError::new("the read failed"))
    }
}

/// A work that closes the queue when it is asked.
struct Closes(WorkQueue);

impl BackgroundWork for Closes {
    fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
        self.0.close();
        Due::Done
    }

    fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
        Ok(())
    }
}

/// Makes `edit` while the work of node 1 is blocked, lets the work fail, and returns how many
/// errors `run` gave.
fn errors_after(fails_as: FailsAs, edit: impl FnOnce(&mut Graph<f32>)) -> usize {
    let (mut graph, mut renderer, queue) = graph();
    let (entered, is_entered) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let node = Failing {
        fails_as,
        gate: Some((entered, released)),
    };
    graph.add(NodeKey::new(1), node).unwrap();
    graph.commit().unwrap();
    // The renderer takes it, so that `edit` can commit.
    renderer.render(Samples::new(64), |_, _, _| {});
    let thread = thread::spawn({
        let queue = queue.clone();
        move || {
            let mut errors = 0;
            queue.run(|failure| {
                assert_eq!(failure.key(), Some(NodeKey::new(1)));
                errors += 1;
            });
            errors
        }
    });
    is_entered.recv_timeout(HANG).expect("the work is served");
    edit(&mut graph);
    // The thread gets to it once the failure is dealt with.
    let _ = queue.add(Box::new(Closes(queue.clone())));
    release.send(()).unwrap();
    thread.join().unwrap()
}

/// Puts a healthy node in the place of node 1.
fn replace(graph: &mut Graph<f32>) {
    graph.remove(NodeKey::new(1)).unwrap();
    add(graph, 1);
}

#[test]
fn what_a_work_fails_with_after_its_node_is_removed_is_not_reported() {
    for fails_as in [FailsAs::StepError, FailsAs::StepPanic, FailsAs::AnswerPanic] {
        assert_eq!(errors_after(fails_as, |_| {}), 1, "the node is there");
        // Not committed yet: the renderer still plays the node.
        assert_eq!(errors_after(fails_as, replace), 0);
        assert_eq!(
            errors_after(fails_as, |graph| {
                replace(graph);
                graph.commit().unwrap();
            }),
            0
        );
        assert_eq!(
            errors_after(fails_as, |graph| {
                let kept: Result<(), ()> = graph.transaction(|graph| {
                    replace(graph);
                    Ok(())
                });
                kept.unwrap();
            }),
            0
        );
        assert_eq!(
            errors_after(fails_as, |graph| {
                let _: Result<(), ()> = graph.transaction(|graph| {
                    replace(graph);
                    Err(())
                });
            }),
            1,
            "the removal is undone"
        );
    }
}

/// The failures that wait, to be looked at after later edits.
fn failures(queue: &WorkQueue) -> Vec<WorkFailure> {
    let mut failures = Vec::new();
    let _ = queue.run_for(Duration::from_millis(1), |failure| failures.push(failure));
    failures
}

/// The callback has passed every check of the queue and waits for the app's lock, while the app
/// puts another node under the key.
#[test]
fn a_callback_that_waits_for_a_lock_is_told_that_its_node_is_removed() {
    let (mut graph, _renderer, queue) = graph();
    report(&add(&mut graph, 1), "the read failed");
    let app = Arc::new(Mutex::new(graph));
    let patch = app.lock().unwrap();
    let (entered, is_entered) = mpsc::channel();
    let thread = thread::spawn({
        let (app, queue) = (Arc::clone(&app), queue.clone());
        move || {
            let mut blamed = Vec::new();
            let _ = queue.run_for(Duration::from_millis(1), |failure| {
                entered.send(()).unwrap();
                let _graph = app.lock().unwrap();
                blamed.push((failure.key(), failure.is_node_removed()));
            });
            blamed
        }
    });
    is_entered.recv_timeout(HANG).expect("the callback runs");
    let mut graph = patch;
    replace(&mut graph);
    drop(graph);
    assert_eq!(thread.join().unwrap(), [(Some(NodeKey::new(1)), true)]);
}

#[test]
fn a_failure_says_removed_only_once_no_transaction_can_undo_that() {
    let (mut graph, _renderer, queue) = graph();
    report(&add(&mut graph, 1), "one");
    let failure = failures(&queue).pop().expect("it was reported");
    assert!(!failure.is_node_removed());
    let remove = |graph: &mut Graph<f32>| graph.remove(NodeKey::new(1)).unwrap();

    let _: Result<(), ()> = graph.transaction(|graph| {
        remove(graph);
        assert!(!failure.is_node_removed());
        add(graph, 1);
        Err(())
    });
    assert!(!failure.is_node_removed(), "undone");

    // Kept by the inner transaction, undone with the outer one.
    let _: Result<(), ()> = graph.transaction(|graph| {
        let inner: Result<(), ()> = graph.transaction(|graph| {
            remove(graph);
            add(graph, 1);
            Ok(())
        });
        inner?;
        assert!(!failure.is_node_removed());
        Err(())
    });
    assert!(!failure.is_node_removed(), "undone by the outer one");

    let kept: Result<(), ()> = graph.transaction(|graph| {
        remove(graph);
        assert!(!failure.is_node_removed());
        Ok(())
    });
    assert_eq!(kept, Ok(()));
    assert!(failure.is_node_removed());
    add(&mut graph, 1);
    assert!(failure.is_node_removed(), "it stays so");
    assert_eq!(failure.into_error().to_string(), "one");
}

/// Where the queue closes while a work is asked, its entry is gone when the answer comes.
#[test]
fn an_answer_that_panics_as_the_queue_closes_is_reported() {
    for is_removed in [false, true] {
        let (mut graph, mut renderer, queue) = graph();
        let (entered, is_entered) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let node = Failing {
            fails_as: FailsAs::AnswerPanic,
            gate: Some((entered, released)),
        };
        graph.add(NodeKey::new(1), node).unwrap();
        graph.commit().unwrap();
        renderer.render(Samples::new(64), |_, _, _| {});
        let thread = thread::spawn({
            let queue = queue.clone();
            move || {
                let mut keys = Vec::new();
                queue.run(|failure| keys.push(failure.key()));
                keys
            }
        });
        is_entered.recv_timeout(HANG).expect("the work is asked");
        if is_removed {
            graph.remove(NodeKey::new(1)).unwrap();
        }
        queue.close();
        release.send(()).unwrap();
        let expected: &[_] = if is_removed {
            &[]
        } else {
            &[Some(NodeKey::new(1))]
        };
        assert_eq!(thread.join().unwrap(), expected);
    }
}
