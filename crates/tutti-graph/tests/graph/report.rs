//! The errors a node reports with its `ErrorReporter`, outside its work.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use tutti_graph::{
    AudioOutput, ChannelMap, Declaration, ErrorReporter, Graph, Io, Node, NodeKey, PrepareContext,
    PrepareError, Processor, Renderer, Samples, WorkError, WorkQueue,
};

/// A guard against a hang, never a speed claim.
const HANG: Duration = Duration::from_secs(20);

/// Where a test finds the reporter of the node that was prepared last.
type Slot = Arc<Mutex<Option<ErrorReporter>>>;

/// A node that asks for a reporter, and reports each block it renders.
struct Reading {
    slot: Slot,
}

struct ReadingProcessor {
    reporter: ErrorReporter,
    blocks: usize,
    out: AudioOutput,
}

impl Node<f32> for Reading {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        let reporter = cx.error_reporter();
        *self.slot.lock().unwrap() = Some(reporter.clone());
        let processor = ReadingProcessor {
            reporter,
            blocks: 0,
            out,
        };
        Ok((declaration, Box::new(processor)))
    }
}

impl Processor<f32> for ReadingProcessor {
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
    let slot = Slot::default();
    let node = Reading {
        slot: Arc::clone(&slot),
    };
    graph.add(NodeKey::new(key), node).unwrap();
    let reporter = slot.lock().unwrap().take();
    reporter.expect("prepare asked for one")
}

fn report(reporter: &ErrorReporter, message: &str) {
    reporter.report(WorkError::new(message.to_owned()));
}

/// Takes what the queue has to report on this thread.
fn served(queue: &WorkQueue) -> Vec<(u64, String)> {
    let mut errors = Vec::new();
    let _ = queue.run_for(Duration::from_millis(1), |key, error| {
        errors.push((key.expect("a node's").get(), error.to_string()));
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
fn only_the_last_eight_errors_of_a_node_wait() {
    let (mut graph, _renderer, queue) = graph();
    let reporter = add(&mut graph, 1);
    let other = add(&mut graph, 2);
    for n in 0..100 {
        report(&reporter, &n.to_string());
    }
    report(&other, "one");
    let mut expected: Vec<_> = (92..100).map(|n| (1, n.to_string())).collect();
    expected.push((2, "one".to_owned()));
    assert_eq!(served(&queue), expected);
}

#[test]
fn errors_reported_before_a_node_is_removed_still_come() {
    let (mut graph, _renderer, queue) = graph();
    let reporter = add(&mut graph, 1);
    report(&reporter, "before");
    graph.remove(NodeKey::new(1)).unwrap();
    drop(reporter);
    graph.commit().unwrap();
    assert_eq!(served(&queue), owned(&[(1, "before")]));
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
        assert_eq!(served(&queue), [], "it may still be undone");
        Ok(())
    });
    assert_eq!(result, Ok(()));
    assert_eq!(
        served(&queue),
        owned(&[(1, "inner"), (2, "added and removed")])
    );
}

#[test]
fn a_report_wakes_a_thread_in_run() {
    let (mut graph, _renderer, queue) = graph();
    let reporter = add(&mut graph, 3);
    let (sender, errors) = mpsc::channel();
    let thread = thread::spawn({
        let queue = queue.clone();
        move || {
            queue.run(|key, error| {
                let _ = sender.send((key, error.to_string()));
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
struct Counted(Arc<AtomicUsize>);

impl std::fmt::Display for Counted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("counted")
    }
}

impl std::error::Error for Counted {}

impl Drop for Counted {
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
    let error = || WorkError::new(Counted(Arc::clone(&drops)));
    drop(error());
    assert_eq!(drops.load(Ordering::SeqCst), 1);

    let (mut graph, _renderer, queue) = graph();
    let reporter = add(&mut graph, 1);
    for _ in 0..10 {
        reporter.report(error());
    }
    assert_eq!(drops.load(Ordering::SeqCst), 3, "the two oldest");
    // A report that panics drops the error while the panic unwinds, and the others still come.
    let mut reports = 0;
    let _ = queue.run_for(Duration::from_millis(1), |_, _error| {
        reports += 1;
        assert!(reports > 1, "a bug in the report");
    });
    assert_eq!((reports, drops.load(Ordering::SeqCst)), (8, 11));

    // Where the queue is closed, an error goes with the last who could report it.
    queue.close();
    reporter.report(error());
    drop((reporter, graph, _renderer));
    assert_eq!(drops.load(Ordering::SeqCst), 12);
}
