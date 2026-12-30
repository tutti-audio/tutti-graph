//! [`WorkQueue`], which does the background work of all nodes on threads of the app.
//!
//! # Who waits for what
//!
//! Every work has its own notifier and [`Listener`], with a waker that only marks that work. A
//! node with a readiness and no work has them too, under an id of its own. One thread at a time
//! runs the [`Tick`] that calls those wakers, and the others wait on a condition
//! variable. A thread that takes a step while another waits wakes it, so that it takes the tick.
//!
//! Code of another crate never runs under a lock: [`BackgroundWork::due`] and
//! [`BackgroundWork::step`] run with the work taken out of the queue, and the drop of a work, a
//! listener or an error and the report of an error run after. So each of them may call the queue.
//!
//! # Lock order
//!
//! `work_table` is the queue's lock. `notified_works` is a leaf: a waker takes it and nothing
//! else. `change_notifiers` is a [`NotifierList`], under whose own lock only notifications are
//! made.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::MutexGuard;
use std::sync::Weak;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Context, Wake, Waker};
use std::time::Duration;

use tutti_graph_node::{BackgroundWork, Due, ErrorReceiver, WorkContext, WorkError};
use tutti_graph_render::Metrics;
use tutti_graph_spec::NodeKey;
use tutti_rt_lock::{Condvar, Mutex};
use tutti_rt_notify::{Listener, Notifier, NotifierList, Notifiers, NotifiersHandle, Tick};
use tutti_rt_panic::{Payload, catch};
use tutti_rt_seqlock::Generation;
use tutti_units::{Frame, Seconds};
use web_time::Instant;

/// A wait that is as good as for ever.
const LONGEST_WAIT: Duration = Duration::from_secs(3600);
/// A notification asks a work no sooner than this after its last step ended, and a step that
/// failed is followed by nothing for this long.
const MIN_PAUSE_AFTER_STEP: Duration = Duration::from_millis(10);
/// A step that is due because its time has passed ranks no further off than this after that time,
/// so that works that are always urgent cannot keep it waiting for ever.
const MAX_DELAY_PAST_DEADLINE: Duration = Duration::from_millis(100);

/// The background work of the nodes of a graph, and whatever else you [add](Self::add).
///
/// [`GraphBuilder::build`](crate::GraphBuilder::build) returns one beside the graph, and
/// [`new`](Self::new) makes one with no graph. A node's work
/// arrives at the [`commit`](crate::Graph::commit) that sends the node. Once the renderer takes a
/// commit without the node, a thread that serves the queue drops it.
///
/// **Nothing happens unless you serve it.** Call [`run`](Self::run) on threads of your own, or
/// [`run_for`](Self::run_for) from a loop, as in a web page. Until then a node that reads from a
/// file is silent and never [ready](crate::Graph::is_ready).
///
/// Use two threads or more. A step can take as long as the file or disk it reads, and with one
/// thread, or with `run_for`, the other works wait that long: a file read more slowly than it plays
/// then makes healthy ones lose sound too.
///
/// Every clone serves the same work. [`close`](Self::close), dropping the last clone, or for a
/// graph's queue dropping the graph, drops all work.
///
/// # Examples
///
/// Two threads serving work of your own:
///
/// ```
/// use std::thread;
/// use tutti_graph::{BackgroundWork, Due, Graph, Seconds, WorkContext, WorkError};
///
/// /// Says one thing and is done.
/// struct ReportOnce(bool);
///
/// impl BackgroundWork for ReportOnce {
///     fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
///         if self.0 { Due::Done } else { Due::Now { time_left: Seconds::ZERO } }
///     }
///
///     fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
///         self.0 = true;
///         Err(WorkError::new("it is only said"))
///     }
/// }
///
/// let parts = Graph::<f32>::builder().workers(0).build()?;
/// let (error_sender, errors) = std::sync::mpsc::channel();
/// let threads: Vec<_> = (0..2)
///     .map(|_| {
///         let (queue, error_sender) = (parts.work_queue.clone(), error_sender.clone());
///         thread::spawn(move || queue.run(|failure| drop(error_sender.send(failure.error().to_string()))))
///     })
///     .collect();
///
/// let _ = parts.work_queue.add(Box::new(ReportOnce(false)));
/// assert_eq!(errors.recv()?, "it is only said");
///
/// drop(parts.graph); // `run` returns
/// for thread in threads {
///     thread.join().expect("it ends");
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[must_use = "no work is done unless the queue is served, and the last clone to drop drops it all"]
pub struct WorkQueue {
    queue: Arc<Queue>,
}

/// Work added to a [`WorkQueue`] by hand, as [`WorkQueue::add`] returns it. Dropping it leaves the
/// work where it is.
///
/// # Examples
///
/// ```
/// use std::time::Duration;
/// use tutti_graph::{BackgroundWork, Due, Graph, WorkContext, WorkError};
///
/// /// Waits to be told of something.
/// struct WaitingWork;
///
/// impl BackgroundWork for WaitingWork {
///     fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
///         Due::After { wait: Duration::from_secs(60), time_left: None }
///     }
///
///     fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
///         Ok(())
///     }
/// }
///
/// let parts = Graph::<f32>::builder().workers(0).build()?;
/// let handle = parts.work_queue.add(Box::new(WaitingWork));
/// handle.notifier().notify(); // It is asked again.
/// assert!(!handle.is_finished());
///
/// handle.cancel();
/// parts.work_queue.run_for(Duration::from_millis(1), |_| {}); // A thread that serves drops it.
/// assert!(handle.is_finished());
/// # Ok::<(), tutti_graph::GraphBuildError>(())
/// ```
pub struct WorkHandle {
    queue: Weak<Queue>,
    /// `None` if the queue was closed.
    work_id: Option<u64>,
    notifier: Notifier,
    is_finished: Arc<AtomicBool>,
}

impl WorkHandle {
    /// Returns the notifier of the work, the one it gets as
    /// [`WorkContext::notifier`](crate::WorkContext::notifier): give it to whatever changes what
    /// the work must do.
    #[must_use]
    pub fn notifier(&self) -> &Notifier {
        &self.notifier
    }

    /// Has the work dropped, as if it had said [`Due::Done`]. A step under way is finished first,
    /// and a thread that serves the queue drops the work, so this returns before it is gone.
    pub fn cancel(&self) {
        if let (Some(queue), Some(id)) = (self.queue.upgrade(), self.work_id) {
            queue.cancel(id);
        }
    }

    /// Returns whether the work is dropped, for whatever reason.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.is_finished.load(Ordering::Acquire)
    }
}

impl core::fmt::Debug for WorkHandle {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("WorkHandle")
            .field("is_finished", &self.is_finished())
            .finish_non_exhaustive()
    }
}

/// The graph's end of the queue: dropping it closes the queue.
pub(crate) struct WorkSender {
    queue: Arc<Queue>,
}

struct Queue {
    work_table: Mutex<WorkTable>,
    idle_threads: Condvar,
    /// Ends the wait of the thread that runs the tick.
    waiter_wake: Notifier,
    /// Makes the notifiers of the works.
    notifiers_handle: NotifiersHandle,
    notified_works: Arc<NotifiedWorks>,
    /// What takes the errors of the nodes that report them outside their work.
    error_receivers: Mutex<Vec<NodeErrors>>,
    /// Held by the thread that reports those errors, so that each node's stay in order.
    report_order_lock: Mutex<()>,
    /// Who is told that the renderer took a commit, or that what a graph is ready for may have
    /// changed.
    change_notifiers: NotifierList,
    /// Of the graph's renderer, or `None` for a queue made without a graph.
    renderer_metrics: Option<Metrics>,
    queue_clones: AtomicUsize,
}

/// What takes the errors that one node reports outside its work.
pub(crate) struct NodeErrors {
    pub(crate) key: NodeKey,
    pub(crate) receiver: ErrorReceiver,
    pub(crate) is_node_removed: Arc<AtomicBool>,
}

impl NodeErrors {
    /// Whether nothing is left to take: no more errors come, or none would be reported.
    fn is_done(&self) -> bool {
        self.is_node_removed.load(Ordering::Acquire)
            || self.receiver.is_closed() && self.receiver.is_empty()
    }
}

/// An error that [`WorkQueue::run`] or [`WorkQueue::run_for`] hands to its callback: what a
/// node's work returned, what it panicked with, what the node reported with an
/// [`ErrorReporter`](crate::ErrorReporter), or the same of work added by hand.
///
/// Nothing of a node that is removed for good is handed over. A node can still be removed between
/// that and what the callback does with the failure: while the callback waits for a lock, another
/// thread may remove the node and add another one under its key. So a callback that waits for the
/// lock under which the app removes nodes shall ask [`is_node_removed`](Self::is_node_removed)
/// once it holds it, or it blames the new node.
///
/// # Examples
///
/// ```
/// use std::sync::Mutex;
/// use std::time::Duration;
/// use tutti_graph::{Graph, WorkFailure};
///
/// /// Marks the node of `failure` as broken. The app edits its graph under the same lock.
/// fn mark_broken(app: &Mutex<Graph<f32>>, failure: WorkFailure) {
///     let graph = app.lock().expect("no edit panicked");
///     if failure.is_node_removed() {
///         return; // Its key may mean another node now.
///     }
///     if let Some(key) = failure.key() {
///         eprintln!("{key:?}, one of {graph:?}: {}", failure.error());
///     }
/// }
///
/// let parts = Graph::<f32>::builder().workers(0).build()?;
/// let app = Mutex::new(parts.graph);
/// parts
///     .work_queue
///     .run_for(Duration::from_millis(4), |failure| mark_broken(&app, failure));
/// # Ok::<(), tutti_graph::GraphBuildError>(())
/// ```
pub struct WorkFailure {
    key: Option<NodeKey>,
    error: WorkError,
    is_node_removed: Arc<AtomicBool>,
}

impl WorkFailure {
    /// Returns the key of the node, or `None` for work [added](WorkQueue::add) by hand.
    #[must_use]
    pub fn key(&self) -> Option<NodeKey> {
        self.key
    }

    /// Returns the error. For a panic, it says so and has the panic's message.
    #[must_use]
    pub fn error(&self) -> &WorkError {
        &self.error
    }

    /// Returns the error, to keep it.
    #[must_use]
    pub fn into_error(self) -> WorkError {
        self.error
    }

    /// Returns whether the node has been removed for good by now, so that its key may mean another
    /// node: by [`Graph::remove`](crate::Graph::remove), or, in a
    /// [transaction](crate::Graph::transaction), once the outermost one is kept. It is `false`
    /// while a transaction could still bring the node back, and for work added by hand. Once
    /// `true`, it stays so. A graph that is dropped has not removed its nodes.
    ///
    /// The answer holds for as long as no other thread can edit the graph: ask under the lock
    /// under which the app removes nodes, held for a whole transaction. See [`WorkFailure`].
    #[must_use]
    pub fn is_node_removed(&self) -> bool {
        self.is_node_removed.load(Ordering::Acquire)
    }
}

impl core::fmt::Debug for WorkFailure {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("WorkFailure")
            .field("key", &self.key)
            .field("error", &self.error)
            .field("is_node_removed", &self.is_node_removed())
            .finish()
    }
}

/// Says that a work is gone, when it is dropped with its entry.
struct FinishedSignal {
    is_finished: Arc<AtomicBool>,
    /// Told of the work of a node.
    change_notifiers: Option<NotifierList>,
}

impl Drop for FinishedSignal {
    fn drop(&mut self) {
        self.is_finished.store(true, Ordering::Release);
        if let Some(change_notifiers) = &self.change_notifiers {
            change_notifiers.notify();
        }
    }
}

/// A work that a closed queue did not take. Its drop is code of the app, so the caller of
/// [`WorkSender::add`] says when it is dropped.
pub(crate) struct RefusedWork {
    /// The lock is for `Sync` alone.
    work: Mutex<Option<Box<dyn BackgroundWork>>>,
}

impl Drop for RefusedWork {
    fn drop(&mut self) {
        let work = self.work.lock().take();
        drop_catching_panic(work);
    }
}

/// The works a notification was made for, since the queue last looked.
struct NotifiedWorks {
    work_ids: Mutex<Vec<u64>>,
}

/// The waker of one work's listener.
struct WorkWaker {
    id: u64,
    notified_works: Arc<NotifiedWorks>,
}

impl Wake for WorkWaker {
    fn wake(self: Arc<Self>) {
        self.notified_works.work_ids.lock().push(self.id);
    }
}

struct WorkTable {
    entries: BTreeMap<u64, WorkEntry>,
    next_id: u64,
    /// The steps taken, which says who was served longest ago.
    steps_taken: u64,
    /// Those of the nodes without work, by ids that no work has.
    node_listeners: BTreeMap<u64, NodeListener>,
    /// `None` once the queue is closed.
    notifiers: Option<Notifiers>,
    /// `None` while a thread waits on it.
    waiter: Option<NotificationWaiter>,
    /// When the thread that waits for notifications looks again by itself.
    waiter_wakes_at: Option<Instant>,
}

/// What one thread at a time waits for notifications with.
struct NotificationWaiter {
    /// `None` where no thread can wait, as on the web.
    tick: Option<Tick>,
    wake_listener: Listener,
}

/// The listener of a node that has a [`Readiness`](tutti_graph_node::Readiness) and no work: a
/// notification by the node goes on to who waits for the graph's readiness.
struct NodeListener {
    listener: Listener,
    waker: Waker,
}

impl NodeListener {
    /// Takes a notification made since the last look, and has the waker in place again. Returns
    /// whether there was one, and whether another has come since.
    fn take_notification(&mut self) -> (bool, bool) {
        let mut cx = Context::from_waker(&self.waker);
        let is_notified = pin!(self.listener.notified()).poll(&mut cx).is_ready();
        // The first poll took the notification, this one puts the waker in place.
        let is_notified_again =
            is_notified && pin!(self.listener.notified()).poll(&mut cx).is_ready();
        (is_notified, is_notified_again)
    }
}

/// Has the queue keep the listener of a node without work for as long as this is kept. Its drop
/// takes the queue's lock.
pub(crate) struct NodeListenerGuard {
    queue: Weak<Queue>,
    id: u64,
}

impl Drop for NodeListenerGuard {
    fn drop(&mut self) {
        if let Some(queue) = self.queue.upgrade() {
            // A closed queue has none left.
            let removed = queue.work_table.lock().node_listeners.remove(&self.id);
            // Outside the lock.
            drop(removed);
            // Where nobody serves, a list that only grew with the nodes added.
            queue
                .notified_works
                .work_ids
                .lock()
                .retain(|&id| id != self.id);
        }
    }
}

struct WorkEntry {
    key: Option<NodeKey>,
    /// Set once the node is removed for good, after which nothing of it is reported.
    is_node_removed: Arc<AtomicBool>,
    /// `None` while a thread asks it or does a step of it.
    work: Option<Box<dyn BackgroundWork>>,
    notifier: Notifier,
    listener: Listener,
    waker: Waker,
    /// To be asked at the next look.
    needs_asking: bool,
    /// To be asked at this time.
    ask_at: Option<Instant>,
    /// Due at once.
    is_due_at_once: bool,
    /// Due at this time.
    due_at: Option<Instant>,
    /// When something is missing.
    shortage_at: Option<Instant>,
    /// The number of its latest step.
    last_step_number: u64,
    last_step_ended_at: Option<Instant>,
    /// The commit that takes its node out, once one is made.
    removing_commit: Option<Generation>,
    is_cancelled: bool,
    /// Dropped after the work, so that whatever it held is let go of by then.
    _finished_signal: FinishedSignal,
}

impl WorkEntry {
    fn is_due(&self, now: Instant) -> bool {
        self.work.is_some() && (self.is_due_at_once || self.due_at.is_some_and(|at| at <= now))
    }

    /// Whether the work is to be dropped, with the renderer at `running`.
    fn should_drop(&self, running: Generation) -> bool {
        self.is_cancelled
            || self
                .removing_commit
                .is_some_and(|at| running.has_reached(at))
    }

    /// A notification was made for this work.
    fn on_notification(&mut self, now: Instant) {
        match self
            .last_step_ended_at
            .and_then(|at| at.checked_add(MIN_PAUSE_AFTER_STEP))
        {
            Some(earliest) if earliest > now => self.ask_at = Some(earliest),
            _ => self.needs_asking = true,
        }
    }

    /// When the thread that waits must look at it again.
    fn next_wake_time(&self, now: Instant) -> Option<Instant> {
        if self.needs_asking || self.is_due_at_once {
            return Some(now);
        }
        [self.ask_at, self.due_at].into_iter().flatten().min()
    }

    /// Takes the work out to ask it, with the waker in place so that a notification made while it
    /// answers is not lost.
    fn take_for_asking(&mut self) -> Option<AskedWork> {
        let work = self.work.take()?;
        self.needs_asking = false;
        self.ask_at = None;
        // A notification that waits already is what is being answered.
        let mut cx = Context::from_waker(&self.waker);
        if pin!(self.listener.notified()).poll(&mut cx).is_ready()
            && pin!(self.listener.notified()).poll(&mut cx).is_ready()
        {
            self.needs_asking = true;
        }
        Some(AskedWork {
            id: 0,
            key: self.key,
            is_node_removed: Arc::clone(&self.is_node_removed),
            work,
            notifier: self.notifier.clone(),
        })
    }

    /// Records what the work answered at `now`.
    fn record_answer(&mut self, due: Due, now: Instant) {
        let instant_after = |time: Duration| now.checked_add(time.min(LONGEST_WAIT)).unwrap_or(now);
        let instant_after_seconds = |time: Seconds| {
            instant_after(Duration::try_from_secs_f64(time.get().max(0.0)).unwrap_or(LONGEST_WAIT))
        };
        match due {
            Due::Now { time_left } => {
                self.is_due_at_once = true;
                self.shortage_at = Some(instant_after_seconds(time_left));
            }
            Due::After { wait, time_left } => {
                let wait = instant_after(wait);
                self.is_due_at_once = false;
                self.due_at = Some(self.due_at.map_or(wait, |old| old.min(wait)));
                self.shortage_at = time_left.map(instant_after_seconds);
            }
            Due::Done => {}
        }
    }

    /// Where the step stands among the due ones: the sooner, the earlier it is taken.
    fn priority_time(&self, longest_from_now: Instant) -> Instant {
        let shortage_at = self.shortage_at.unwrap_or(longest_from_now);
        match self.due_at {
            Some(due_at) if !self.is_due_at_once => shortage_at.min(
                due_at
                    .checked_add(MAX_DELAY_PAST_DEADLINE)
                    .unwrap_or(longest_from_now),
            ),
            _ => shortage_at,
        }
    }
}

/// A work to ask.
struct AskedWork {
    id: u64,
    /// As the entry's, which is gone once the queue is closed.
    key: Option<NodeKey>,
    is_node_removed: Arc<AtomicBool>,
    work: Box<dyn BackgroundWork>,
    notifier: Notifier,
}

/// A step to take.
struct DueStep {
    id: u64,
    key: Option<NodeKey>,
    is_node_removed: Arc<AtomicBool>,
    work: Box<dyn BackgroundWork>,
    notifier: Notifier,
}

/// Works taken out to be asked.
struct AskBatch {
    works_to_ask: Vec<AskedWork>,
    /// When they were taken, which is what their answers count from.
    taken_at: Instant,
    /// Works to drop outside the lock.
    to_drop: Vec<WorkEntry>,
    /// Whether a node without work has notified, which goes on to who waits for readiness.
    is_node_notified: bool,
}

/// What there is to do once every asked work has answered.
struct StepSelection {
    due_step: Option<DueStep>,
    /// Whether another work is due too.
    has_more_due: bool,
    /// When to look again without a notification.
    wake_at: Instant,
}

type ReportError<'a> = dyn FnMut(WorkFailure) + 'a;

/// Drops a value of the app's, whose drop may panic.
pub(crate) fn drop_catching_panic<T>(value: T) {
    if let Err(payload) = catch(|| drop(value)) {
        // The payload of that panic could panic again in its own drop.
        let _ = catch(|| drop(payload));
    }
}

/// Calls `report`, unless the node of the error is removed for good: whoever removed it does not
/// ask any more, and its key may mean another node.
fn report_unless_removed(report: &mut ReportError<'_>, failure: WorkFailure) {
    if failure.is_node_removed() {
        return;
    }
    if let Err(payload) = catch(|| report(failure)) {
        drop_catching_panic(payload);
    }
}

fn report_panic(
    report: &mut ReportError<'_>,
    key: Option<NodeKey>,
    is_node_removed: Arc<AtomicBool>,
    payload: Payload,
) {
    let error = WorkError::new(format!("the work panicked: {}", payload.message()));
    drop_catching_panic(payload);
    let failure = WorkFailure {
        key,
        error,
        is_node_removed,
    };
    report_unless_removed(report, failure);
}

impl Queue {
    /// Returns a queue with no work and one [`WorkQueue`] to serve it.
    fn new(renderer_metrics: Option<Metrics>) -> Arc<Self> {
        let (notifiers, tick) = Notifiers::new();
        let (waiter_wake, listener) = notifiers.notifier();
        let notifiers_handle = notifiers.handle();
        Arc::new(Self {
            work_table: Mutex::new(WorkTable {
                entries: BTreeMap::new(),
                next_id: 0,
                node_listeners: BTreeMap::new(),
                steps_taken: 0,
                notifiers: Some(notifiers),
                waiter: Some(NotificationWaiter {
                    tick,
                    wake_listener: listener,
                }),
                waiter_wakes_at: None,
            }),
            idle_threads: Condvar::new(),
            waiter_wake,
            notifiers_handle,
            notified_works: Arc::new(NotifiedWorks {
                work_ids: Mutex::new(Vec::new()),
            }),
            error_receivers: Mutex::new(Vec::new()),
            report_order_lock: Mutex::new(()),
            change_notifiers: NotifierList::new(),
            renderer_metrics,
            queue_clones: AtomicUsize::new(1),
        })
    }

    fn first_unrendered_frame(&self) -> Frame {
        Frame::new(
            self.renderer_metrics
                .as_ref()
                .map_or(0, Metrics::frames_rendered),
        )
    }

    /// Returns the commit that the renderer is playing: with no graph, the one before the first.
    fn running_generation(&self) -> Generation {
        self.renderer_metrics
            .as_ref()
            .map_or(Generation::new(0), |metrics| metrics.running().generation)
    }

    /// Takes out the works that are to be asked, and those that are to be dropped.
    fn take_works_to_ask(&self, work_table: &mut WorkTable) -> AskBatch {
        let taken_at = Instant::now();
        let running = self.running_generation();
        let notified_ids = std::mem::take(&mut *self.notified_works.work_ids.lock());
        let mut is_node_notified = false;
        for id in notified_ids {
            if let Some(entry) = work_table.entries.get_mut(&id) {
                entry.on_notification(taken_at);
            } else if let Some(node_listener) = work_table.node_listeners.get_mut(&id) {
                let (is_notified, is_notified_again) = node_listener.take_notification();
                is_node_notified |= is_notified;
                if is_notified_again {
                    self.look_at(id);
                }
            }
        }
        let mut to_drop = Vec::new();
        let mut works_to_ask = Vec::new();
        for (&id, entry) in &mut work_table.entries {
            if entry.work.is_none() {
                continue;
            }
            if entry.should_drop(running) {
                to_drop.push(id);
            } else if (entry.needs_asking || entry.ask_at.is_some_and(|at| at <= taken_at))
                && let Some(asked) = entry.take_for_asking()
            {
                works_to_ask.push(AskedWork { id, ..asked });
            }
        }
        let to_drop = to_drop
            .into_iter()
            .filter_map(|id| work_table.entries.remove(&id))
            .collect();
        AskBatch {
            works_to_ask,
            taken_at,
            to_drop,
            is_node_notified,
        }
    }

    /// Has a thread that serves look at what `id` names, as if it had been notified.
    fn look_at(&self, id: u64) {
        self.notified_works.work_ids.lock().push(id);
        self.waiter_wake.notify();
    }

    /// Takes the due step that runs out first, of equals the one served longest ago.
    fn select_step(&self, work_table: &mut WorkTable) -> StepSelection {
        let now = Instant::now();
        let running = self.running_generation();
        let longest_from_now = now + LONGEST_WAIT;
        let mut due = 0_usize;
        let mut most_urgent: Option<(Instant, u64, u64)> = None;
        let mut wake_at = longest_from_now;
        for (&id, entry) in &work_table.entries {
            if entry.work.is_some() && entry.should_drop(running) {
                // Cancelled, or left behind, since the works to drop were taken out.
                wake_at = now;
            } else if entry.is_due(now) {
                due += 1;
                let priority = (
                    entry.priority_time(longest_from_now),
                    entry.last_step_number,
                    id,
                );
                most_urgent = Some(most_urgent.map_or(priority, |old| old.min(priority)));
            } else if entry.work.is_some() {
                wake_at = entry
                    .next_wake_time(now)
                    .map_or(wake_at, |next| next.min(wake_at));
            }
        }
        let due_step = most_urgent.and_then(|(_, _, id)| {
            let entry = work_table.entries.get_mut(&id)?;
            let work = entry.work.take()?;
            entry.is_due_at_once = false;
            entry.due_at = None;
            entry.ask_at = None;
            Some(DueStep {
                id,
                key: entry.key,
                is_node_removed: Arc::clone(&entry.is_node_removed),
                work,
                notifier: entry.notifier.clone(),
            })
        });
        StepSelection {
            due_step,
            has_more_due: due > 1,
            wake_at,
        }
    }

    /// Wakes the thread that waits for notifications if it would sleep past `entry`. A thread that
    /// does not wait, such as one in `run_for`, has nobody else to tell it.
    fn wake_waiter_if_sooner(&self, wakes_at: Option<Instant>, entry: &WorkEntry) {
        let now = Instant::now();
        let next = entry.next_wake_time(now);
        if wakes_at.is_some_and(|wake_at| next.is_some_and(|next| next < wake_at)) {
            self.waiter_wake.notify();
        }
    }

    /// Asks each work how urgent it is and puts it back, and then drops what was taken out to be
    /// dropped. In this order, as a drop can be slow and no other thread has a work before it is
    /// back.
    fn ask_works(
        &self,
        AskBatch {
            works_to_ask,
            taken_at,
            to_drop,
            is_node_notified,
        }: AskBatch,
        report: &mut ReportError<'_>,
    ) {
        if is_node_notified {
            self.change_notifiers.notify();
        }
        if works_to_ask.is_empty() {
            for entry in to_drop {
                drop_catching_panic(entry);
            }
            return;
        }
        let first_unrendered_frame = self.first_unrendered_frame();
        let answers: Vec<_> = works_to_ask
            .into_iter()
            .map(|mut asked| {
                let (work, notifier) = (&mut asked.work, &asked.notifier);
                let due =
                    catch(|| work.due(&mut WorkContext::new(first_unrendered_frame, notifier)));
                (asked, due)
            })
            .collect();
        let mut finished_entries = Vec::new();
        let mut orphaned_works = Vec::new();
        let mut panicked = Vec::new();
        let mut is_of_a_node = false;
        {
            let mut work_table = self.work_table.lock();
            let wake_at = work_table.waiter_wakes_at;
            let running = self.running_generation();
            for (asked, due) in answers {
                let id = asked.id;
                let Some(entry) = work_table.entries.get_mut(&id) else {
                    // The queue was closed meanwhile. A panic is reported all the same.
                    if let Err(payload) = due {
                        panicked.push((asked.key, asked.is_node_removed, payload));
                    }
                    orphaned_works.push(asked.work);
                    continue;
                };
                is_of_a_node |= entry.key.is_some();
                entry.work = Some(asked.work);
                let should_drop = match due {
                    Ok(Due::Done) => true,
                    Ok(due) => {
                        entry.record_answer(due, taken_at);
                        entry.should_drop(running)
                    }
                    Err(payload) => {
                        panicked.push((entry.key, Arc::clone(&entry.is_node_removed), payload));
                        true
                    }
                };
                if should_drop {
                    finished_entries.extend(work_table.entries.remove(&id));
                } else {
                    self.wake_waiter_if_sooner(wake_at, entry);
                }
            }
        }
        // A node may have become ready by what made its work worth asking.
        if is_of_a_node {
            self.change_notifiers.notify();
        }
        for work in orphaned_works {
            drop_catching_panic(work);
        }
        for entry in to_drop.into_iter().chain(finished_entries) {
            drop_catching_panic(entry);
        }
        for (key, is_node_removed, payload) in panicked {
            report_panic(report, key, is_node_removed, payload);
        }
    }

    /// Does one step of a job and puts its work back.
    fn run_step(&self, due_step: DueStep, report: &mut ReportError<'_>) {
        let DueStep {
            id,
            key,
            is_node_removed,
            mut work,
            notifier,
        } = due_step;
        let first_unrendered_frame = self.first_unrendered_frame();
        let result = catch(|| work.step(&mut WorkContext::new(first_unrendered_frame, &notifier)));
        let mut panicked = None;
        let mut finished_entries = None;
        let error = match result {
            Ok(result) => result.err(),
            Err(payload) => {
                panicked = Some(payload);
                None
            }
        };
        let mut work = Some(work);
        let failed = error.is_some();
        {
            let mut work_table = self.work_table.lock();
            work_table.steps_taken += 1;
            let steps_taken = work_table.steps_taken;
            let wake_at = work_table.waiter_wakes_at;
            let running = self.running_generation();
            let should_drop = panicked.is_some()
                || work_table
                    .entries
                    .get(&id)
                    .is_some_and(|entry| entry.should_drop(running));
            if should_drop {
                finished_entries = work_table.entries.remove(&id);
            } else if let Some(entry) = work_table.entries.get_mut(&id) {
                let now = Instant::now();
                entry.work = work.take();
                entry.last_step_number = steps_taken;
                entry.last_step_ended_at = Some(now);
                // It is asked at once, or a while after a failure, which may well come again.
                entry.needs_asking = !failed;
                entry.ask_at = now.checked_add(MIN_PAUSE_AFTER_STEP).filter(|_| failed);
                self.wake_waiter_if_sooner(wake_at, entry);
            }
        }
        // A work removed while it was stepped is still here, and one that the queue dropped
        // while it was stepped.
        drop_catching_panic(work);
        drop_catching_panic(finished_entries);
        if let Some(error) = error {
            let failure = WorkFailure {
                key,
                error,
                is_node_removed,
            };
            report_unless_removed(report, failure);
        } else if let Some(payload) = panicked {
            report_panic(report, key, is_node_removed, payload);
        }
    }

    /// Has another thread that waits take the waiter, or the next step, before this one is busy.
    fn wake_next_thread(&self, work_table: &WorkTable, has_more_due: bool) {
        if has_more_due || work_table.waiter.is_some() {
            self.idle_threads.notify_one();
        }
    }

    /// Waits for a notification on `waiter`, at most until `until`.
    fn wait_for_notification(&self, waiter: &mut NotificationWaiter, wake_at: Instant) {
        let mut cx = Context::from_waker(Waker::noop());
        // Something changed since the last look.
        if pin!(waiter.wake_listener.notified())
            .poll(&mut cx)
            .is_ready()
        {
            return;
        }
        if let Some(tick) = &mut waiter.tick {
            // It returns `false` once the queue is closed, which the caller sees itself.
            let _ = tick.run_once(wake_at.saturating_duration_since(Instant::now()));
        }
    }

    /// Reports what the nodes have reported with their error reporters, unless another thread is
    /// doing that.
    fn report_node_errors(&self, report: &mut ReportError<'_>) {
        let Some(order_guard) = self.report_order_lock.try_lock() else {
            return;
        };
        let mut errors = Vec::new();
        self.error_receivers.lock().retain(|node| {
            // Read first, so that what was reported before the last reporter was dropped is taken.
            let is_closed = node.receiver.is_closed();
            errors.extend(
                node.receiver
                    .take_errors()
                    .map(|error| (node.key, Arc::clone(&node.is_node_removed), error)),
            );
            !is_closed && !node.is_node_removed.load(Ordering::Acquire)
        });
        for (key, is_node_removed, error) in errors {
            let failure = WorkFailure {
                key: Some(key),
                error,
                is_node_removed,
            };
            // Looked at for each, since a report may remove the node.
            report_unless_removed(report, failure);
        }
        drop(order_guard);
        // What came meanwhile is for the next look: one pass, so that a node that keeps reporting
        // holds up no step.
        let error_receivers = self.error_receivers.lock();
        if error_receivers.iter().any(|node| !node.receiver.is_empty()) {
            self.waiter_wake.notify();
        }
    }

    fn serve_until_closed(&self, report: &mut ReportError<'_>) {
        loop {
            // Here too, and not only while waiting: a thread that always finds a step to take
            // never waits.
            self.collect_notifications();
            self.report_node_errors(report);
            let mut work_table = self.work_table.lock();
            if work_table.notifiers.is_none() {
                return;
            }
            let batch = self.take_works_to_ask(&mut work_table);
            let is_to_ask = !batch.works_to_ask.is_empty() || !batch.to_drop.is_empty();
            if is_to_ask || batch.is_node_notified {
                // Every answer is in before a step is chosen. The answers and the drops may take
                // long, so another thread takes the waiter meanwhile.
                if work_table.waiter.is_some() {
                    self.idle_threads.notify_one();
                }
                drop(work_table);
                self.ask_works(batch, report);
                work_table = self.work_table.lock();
                if work_table.notifiers.is_none() {
                    return;
                }
            }
            let StepSelection {
                due_step,
                has_more_due,
                wake_at,
            } = self.select_step(&mut work_table);
            if let Some(due_step) = due_step {
                self.wake_next_thread(&work_table, has_more_due);
                drop(work_table);
                self.run_step(due_step, report);
                continue;
            }
            match work_table.waiter.take() {
                Some(mut waiter) => {
                    work_table.waiter_wakes_at = Some(wake_at);
                    drop(work_table);
                    self.wait_for_notification(&mut waiter, wake_at);
                    let mut work_table = self.work_table.lock();
                    work_table.waiter_wakes_at = None;
                    work_table.waiter = Some(waiter);
                }
                None => {
                    let wait = wake_at.saturating_duration_since(Instant::now());
                    drop(self.idle_threads.wait_timeout(work_table, wait));
                }
            }
        }
    }

    /// Calls the wakers of the works that were notified, without waiting.
    fn collect_notifications(&self) {
        let mut work_table = self.work_table.lock();
        let Some(mut waiter) = work_table.waiter.take() else {
            // A thread waits on it, which does this.
            return;
        };
        if waiter.tick.is_none() {
            // With no thread to tick, the caller does.
            if let Some(notifiers) = &work_table.notifiers {
                notifiers.tick();
            }
        }
        drop(work_table);
        if let Some(tick) = &mut waiter.tick {
            let _ = tick.run_once(Duration::ZERO);
        }
        self.work_table.lock().waiter = Some(waiter);
    }

    fn add(
        &self,
        key: Option<NodeKey>,
        work: Box<dyn BackgroundWork>,
        (notifier, listener): (Notifier, Listener),
        is_finished: Arc<AtomicBool>,
        is_node_removed: Arc<AtomicBool>,
    ) -> Result<u64, RefusedWork> {
        let finished_signal = FinishedSignal {
            is_finished,
            change_notifiers: key.map(|_| self.change_notifiers.clone()),
        };
        let mut work_table = self.work_table.lock();
        if work_table.notifiers.is_none() {
            drop(work_table);
            // At once: no step comes, so what the node says of itself is final.
            drop(finished_signal);
            return Err(RefusedWork {
                work: Mutex::new(Some(work)),
            });
        }
        work_table.next_id += 1;
        let id = work_table.next_id;
        let notified_works = Arc::clone(&self.notified_works);
        let entry = WorkEntry {
            key,
            is_node_removed,
            work: Some(work),
            notifier,
            listener,
            waker: Waker::from(Arc::new(WorkWaker { id, notified_works })),
            needs_asking: true,
            ask_at: None,
            is_due_at_once: false,
            due_at: None,
            shortage_at: None,
            last_step_number: 0,
            last_step_ended_at: None,
            removing_commit: None,
            is_cancelled: false,
            _finished_signal: finished_signal,
        };
        work_table.entries.insert(id, entry);
        self.wake_threads(work_table);
        Ok(id)
    }

    /// Makes a waiting thread look again.
    fn wake_threads(&self, work_table: MutexGuard<'_, WorkTable>) {
        drop(work_table);
        self.waiter_wake.notify();
        self.idle_threads.notify_one();
    }

    fn cancel(&self, id: u64) {
        let mut work_table = self.work_table.lock();
        if let Some(entry) = work_table.entries.get_mut(&id) {
            entry.is_cancelled = true;
            self.wake_threads(work_table);
        }
    }

    fn close(&self) {
        let (entries, node_listeners, notifiers) = {
            let mut work_table = self.work_table.lock();
            (
                std::mem::take(&mut work_table.entries),
                std::mem::take(&mut work_table.node_listeners),
                work_table.notifiers.take(),
            )
        };
        drop(node_listeners);
        // Dropping the set ends the wait of the thread with the tick.
        drop(notifiers);
        self.idle_threads.notify_all();
        for entry in entries.into_values() {
            drop_catching_panic(entry);
        }
    }
}

impl WorkSender {
    /// Returns both ends of the queue of a graph whose renderer writes `renderer_metrics`.
    pub(crate) fn new_queue_ends(renderer_metrics: Metrics) -> (Self, WorkQueue) {
        let queue = Queue::new(Some(renderer_metrics));
        let work_queue = WorkQueue {
            queue: Arc::clone(&queue),
        };
        (Self { queue }, work_queue)
    }

    /// Makes the notifiers of the works.
    pub(crate) fn notifiers_handle(&self) -> &NotifiersHandle {
        &self.queue.notifiers_handle
    }

    /// Returns what a node's error reporter notifies.
    pub(crate) fn error_notifier(&self) -> &Notifier {
        &self.queue.waiter_wake
    }

    /// Has a thread that serves report what `node_errors` takes.
    pub(crate) fn add_error_receiver(&self, node_errors: NodeErrors) {
        // Held, so that a queue closed meanwhile does not keep it.
        let work_table = self.queue.work_table.lock();
        if work_table.notifiers.is_none() {
            return;
        }
        let mut error_receivers = self.queue.error_receivers.lock();
        // Those of nodes that are gone, so that the list does not grow where nobody serves.
        error_receivers.retain(|node| !node.is_done());
        error_receivers.push(node_errors);
        self.queue.waiter_wake.notify();
    }

    /// Has a thread that serves notify who waits for readiness when `listener`, that of a node
    /// without work, is notified, for as long as the guard is kept. A closed queue serves no
    /// more: it drops the listener and returns `None`.
    pub(crate) fn add_node_listener(&self, listener: Listener) -> Option<NodeListenerGuard> {
        let mut work_table = self.queue.work_table.lock();
        if work_table.notifiers.is_none() {
            drop(work_table);
            drop(listener);
            return None;
        }
        work_table.next_id += 1;
        let id = work_table.next_id;
        let notified_works = Arc::clone(&self.queue.notified_works);
        let node_listener = NodeListener {
            listener,
            waker: Waker::from(Arc::new(WorkWaker { id, notified_works })),
        };
        work_table.node_listeners.insert(id, node_listener);
        drop(work_table);
        // Puts the waker in place, and takes what `prepare` has notified already.
        self.queue.look_at(id);
        Some(NodeListenerGuard {
            queue: Arc::downgrade(&self.queue),
            id,
        })
    }

    /// Adds `notifier` to those told of commits taken and of readiness.
    pub(crate) fn add_change_notifier(&self, notifier: Notifier) {
        self.queue.change_notifiers.add(notifier);
    }

    /// Returns what the renderer notifies when it takes a commit: the queue, which drops the work
    /// of the nodes that left, and the listeners.
    pub(crate) fn commit_notifiers(&self) -> Box<[Notifier]> {
        std::iter::once(self.queue.waiter_wake.clone())
            .chain(self.queue.change_notifiers.to_vec())
            .collect()
    }

    /// Adds the work of the node `key`, with the notifier its `prepare` asked for if it did, and
    /// returns what [`remove_at_commit`](Self::remove_at_commit) takes. `is_finished` is set once
    /// the work is gone, or refused: a closed queue gives it back.
    pub(crate) fn add(
        &self,
        key: NodeKey,
        work: Box<dyn BackgroundWork>,
        notifier: Option<(Notifier, Listener)>,
        is_finished: Arc<AtomicBool>,
        is_node_removed: Arc<AtomicBool>,
    ) -> Result<u64, RefusedWork> {
        let notifier = notifier.unwrap_or_else(|| self.queue.notifiers_handle.notifier());
        self.queue
            .add(Some(key), work, notifier, is_finished, is_node_removed)
    }

    /// Has a thread that serves drop the work `id`, without waiting for a commit.
    pub(crate) fn cancel(&self, id: u64) {
        self.queue.cancel(id);
    }

    /// Has a thread that serves drop the work of every node that was to leave with a commit,
    /// when no renderer is left to take one.
    pub(crate) fn cancel_removed_works(&self) {
        let mut work_table = self.queue.work_table.lock();
        for entry in work_table.entries.values_mut() {
            entry.is_cancelled |= entry.removing_commit.is_some();
        }
        self.queue.wake_threads(work_table);
    }

    /// Has the work `id` asked again, as if it were notified.
    pub(crate) fn ask_again(&self, id: u64) {
        let notifier = {
            let work_table = self.queue.work_table.lock();
            work_table
                .entries
                .get(&id)
                .map(|entry| entry.notifier.clone())
        };
        if let Some(notifier) = notifier {
            notifier.notify();
        }
    }

    /// Has the work `id` dropped, by a thread that serves, once the renderer has taken the commit
    /// `commit`: its drop is code of the app, which must not run inside an edit of the graph. Call
    /// it before that commit is sent, so that its taking finds this.
    pub(crate) fn remove_at_commit(&self, id: u64, commit: Generation) {
        if let Some(entry) = self.queue.work_table.lock().entries.get_mut(&id) {
            entry.removing_commit = Some(commit);
        }
    }
}

impl Drop for WorkSender {
    fn drop(&mut self) {
        self.queue.close();
    }
}

impl WorkQueue {
    /// Creates a queue that belongs to no graph, for work you [add](Self::add).
    ///
    /// Use it for work that lives longer than a graph, or where there is none. A graph has a queue
    /// of its own, which closes with the graph.
    ///
    /// As no renderer counts frames for it, [`WorkContext::first_unrendered_frame`] is zero in its
    /// work. It drops all work on [`close`](Self::close) or when its last clone is dropped. A
    /// thread in [`run`](Self::run) has a clone, and so may a work that adds others: then only
    /// `close` ends it.
    ///
    /// # Examples
    ///
    /// Serving it on a thread of your own until you close it:
    ///
    /// ```
    /// use std::sync::mpsc;
    /// use std::thread;
    /// use tutti_graph::{BackgroundWork, Due, Seconds, WorkContext, WorkError, WorkQueue};
    ///
    /// /// Says one thing and is done.
    /// struct SendOnce(Option<mpsc::Sender<&'static str>>);
    ///
    /// impl BackgroundWork for SendOnce {
    ///     fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
    ///         match self.0 {
    ///             Some(_) => Due::Now { time_left: Seconds::ZERO },
    ///             None => Due::Done,
    ///         }
    ///     }
    ///
    ///     fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
    ///         if let Some(sender) = self.0.take() {
    ///             let _ = sender.send("done");
    ///         }
    ///         Ok(())
    ///     }
    /// }
    ///
    /// let queue = WorkQueue::new();
    /// let worker = queue.clone();
    /// let thread = thread::spawn(move || worker.run(|failure| eprintln!("{}", failure.error())));
    ///
    /// let (sender, receiver) = mpsc::channel();
    /// let _ = queue.add(Box::new(SendOnce(Some(sender))));
    /// assert_eq!(receiver.recv()?, "done");
    ///
    /// queue.close(); // `run` returns
    /// thread.join().expect("it ends");
    /// # Ok::<(), mpsc::RecvError>(())
    /// ```
    #[must_use = "no work is done unless the queue is served, and the last clone to drop drops it all"]
    pub fn new() -> Self {
        Self {
            queue: Queue::new(None),
        }
    }

    /// Adds work that belongs to no node, such as loading an instrument. It is dropped once it
    /// says [`Due::Done`], or once the returned handle [cancels](WorkHandle::cancel) it.
    ///
    /// A closed queue drops it at once, and the handle says it is finished. See [`WorkHandle`] for
    /// an example.
    pub fn add(&self, work: Box<dyn BackgroundWork>) -> WorkHandle {
        let (notifier, listener) = self.queue.notifiers_handle.notifier();
        let is_finished = Arc::new(AtomicBool::new(false));
        let notifier_and_listener = (notifier.clone(), listener);
        let added = self.queue.add(
            None,
            work,
            notifier_and_listener,
            Arc::clone(&is_finished),
            Arc::default(),
        );
        // A refused work is dropped here.
        let work_id = added.ok();
        WorkHandle {
            queue: Arc::downgrade(&self.queue),
            work_id,
            notifier,
            is_finished,
        }
    }

    /// Serves the queue on this thread, and returns when the queue is closed: by
    /// [`close`](Self::close), or because the graph that it belongs to is dropped.
    ///
    /// Call it on as many threads as should work. A thread looks for notifications before each
    /// step it takes, and one of those with nothing to do waits for them. So they are seen while
    /// every thread is busy with a step only once one of those steps ends.
    ///
    /// `report` gets each error a work returns, as a [`WorkFailure`], which has the key of its
    /// node, or `None` for work you [added](Self::add). A work that panics is reported the same way
    /// and dropped; the others go on. It gets the errors that nodes report with an
    /// [`ErrorReporter`](crate::ErrorReporter) too, each node's in the order reported. Of those of
    /// one node that wait to be given, the first 8 are kept and the later ones dropped. What a node
    /// reports before the queue closes is given before this returns.
    ///
    /// Nothing of a node is reported once it is removed for good, by
    /// [`Graph::remove`](crate::Graph::remove) or, in a
    /// [transaction](crate::Graph::transaction), when the outermost one is kept: neither an error
    /// or a panic of its work nor what it reported and still waits. Its key may mean another node
    /// by then. A call of `report` that runs already cannot be taken back: where it waits for the
    /// lock under which you remove nodes, ask [`WorkFailure::is_node_removed`] once it has it.
    ///
    /// It blocks, so it is not for a web page: use [`run_for`](Self::run_for) there. See
    /// [`WorkQueue`] for an example.
    pub fn run(&self, mut report: impl FnMut(WorkFailure)) {
        self.queue.serve_until_closed(&mut report);
        // What was reported just before the queue closed.
        self.queue.report_node_errors(&mut report);
    }

    /// Takes the steps that are due, until none is or `budget` has passed, without ever waiting.
    ///
    /// Use it where no thread may block, such as once per frame of a web page. The budget is
    /// looked at between steps, so one slow step overruns it.
    ///
    /// Returns how long nothing is due unless something is notified, which is zero when the
    /// budget ran out first. A closed queue returns at once.
    ///
    /// `report` gets the errors as that of [`run`](Self::run) does: of those that the nodes report
    /// with an [`ErrorReporter`](crate::ErrorReporter), the first 8 of a node wait for the next
    /// call, and the later ones are dropped. Where no thread is in [`run`](Self::run), call this
    /// after the last render and before the graph is dropped.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    /// use tutti_graph::Graph;
    ///
    /// let parts = Graph::<f32>::builder().workers(0).build()?;
    /// let idle = parts.work_queue.run_for(Duration::from_millis(4), |failure| {
    ///     eprintln!("{:?}: {}", failure.key(), failure.error());
    /// });
    /// assert!(idle > Duration::ZERO); // Nothing to do yet.
    /// # Ok::<(), tutti_graph::GraphBuildError>(())
    /// ```
    pub fn run_for(&self, budget: Duration, mut report: impl FnMut(WorkFailure)) -> Duration {
        let start = Instant::now();
        loop {
            self.queue.collect_notifications();
            self.queue.report_node_errors(&mut report);
            // A thread in `run` that found the waiter gone waits without it, and this thread
            // will not wait on it.
            self.queue.idle_threads.notify_one();
            let batch = self
                .queue
                .take_works_to_ask(&mut self.queue.work_table.lock());
            self.queue.ask_works(batch, &mut report);
            let mut work_table = self.queue.work_table.lock();
            let StepSelection {
                due_step,
                has_more_due,
                wake_at,
            } = self.queue.select_step(&mut work_table);
            let Some(due_step) = due_step else {
                return wake_at.saturating_duration_since(Instant::now());
            };
            self.queue.wake_next_thread(&work_table, has_more_due);
            drop(work_table);
            self.queue.run_step(due_step, &mut report);
            if start.elapsed() >= budget {
                return Duration::ZERO;
            }
        }
    }

    /// Drops all work and ends every [`run`](Self::run). Work added from now on is dropped at
    /// once.
    ///
    /// Call it to let go of files while the graph lives on. A step under way is finished first,
    /// on its own thread, so its work may be dropped a little after this returns.
    pub fn close(&self) {
        self.queue.close();
    }
}

impl Default for WorkQueue {
    /// As [`new`](Self::new).
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for WorkQueue {
    fn clone(&self) -> Self {
        self.queue.queue_clones.fetch_add(1, Ordering::Relaxed);
        Self {
            queue: Arc::clone(&self.queue),
        }
    }
}

impl Drop for WorkQueue {
    fn drop(&mut self) {
        if self.queue.queue_clones.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.queue.close();
        }
    }
}

impl core::fmt::Debug for WorkQueue {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("WorkQueue")
            .field("works", &self.queue.work_table.lock().entries.len())
            .finish_non_exhaustive()
    }
}
