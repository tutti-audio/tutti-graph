//! [`WorkQueue`], which does the background work of all nodes on threads of the app.
//!
//! # Who waits for what
//!
//! Every work has its own notifier and [`Listener`], with a waker that only marks that work. One
//! thread at a time runs the [`Tick`] that calls those wakers, and the others wait on a condition
//! variable. A thread that takes a step while another waits wakes it, so that it takes the tick.
//!
//! # Lock order
//!
//! `works` is the queue's lock. The only code of another crate that runs under it is
//! [`BackgroundWork::due`], which may take the locks of its node's handle and of something the
//! node follows. Nothing that holds such a lock takes `works`. [`BackgroundWork::step`], the drop
//! of a work, a listener or an error, and the report of an error run with no lock. `marked` is a
//! leaf: a waker takes it and nothing else.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::MutexGuard;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Wake, Waker};
use std::time::Duration;

use tutti_graph_node::{BackgroundWork, Due, WorkContext, WorkError};
use tutti_graph_render::Metrics;
use tutti_graph_spec::NodeKey;
use tutti_rt_lock::{Condvar, Mutex};
use tutti_rt_notify::{Listener, Notifier, Notifiers, NotifiersHandle, Tick};
use tutti_rt_panic::{Payload, catch};
use tutti_units::{Frame, Seconds};
use web_time::Instant;

/// A wait that is as good as for ever.
const FOREVER: Duration = Duration::from_secs(3600);
/// A notification asks a work no sooner than this after its last step ended.
const MIN_GAP: Duration = Duration::from_millis(10);

/// The background work of the nodes of a graph, and whatever else you [add](Self::add).
///
/// [`GraphBuilder::build`](crate::GraphBuilder::build) returns one beside the graph. A node's work
/// arrives at the [`commit`](crate::Graph::commit) that sends the node, and is dropped once a
/// commit without the node is running.
///
/// **Nothing happens unless you serve it.** Call [`run`](Self::run) on threads of your own, or
/// [`run_for`](Self::run_for) from a loop, as in a web page. Until then a node that reads from a
/// file is silent and never [prepared](crate::Graph::is_prepared).
///
/// Use two threads or more. A step can take as long as the file or disk it reads, and with one
/// thread, or with `run_for`, the other works wait that long: a file read more slowly than it plays
/// then makes healthy ones lose sound too.
///
/// Every clone serves the same work. Dropping the graph, [`close`](Self::close) or dropping the
/// last clone drops all work.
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
/// struct Once(bool);
///
/// impl BackgroundWork for Once {
///     fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
///         if self.0 { Due::Done } else { Due::Now { runs_out: Seconds::ZERO } }
///     }
///
///     fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
///         self.0 = true;
///         Err(WorkError::new("it is only said"))
///     }
/// }
///
/// let parts = Graph::<f32>::builder().workers(0).build()?;
/// let (said, heard) = std::sync::mpsc::channel();
/// let threads: Vec<_> = (0..2)
///     .map(|_| {
///         let (queue, said) = (parts.work.clone(), said.clone());
///         thread::spawn(move || queue.run(|_, error| drop(said.send(error.to_string()))))
///     })
///     .collect();
///
/// let _ = parts.work.add(Box::new(Once(false)));
/// assert_eq!(heard.recv()?, "it is only said");
///
/// drop(parts.graph); // `run` returns
/// for thread in threads {
///     thread.join().expect("it ends");
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct WorkQueue {
    queue: Arc<Queue>,
}

/// The graph's end of the queue: dropping it closes the queue.
pub(crate) struct WorkSender {
    queue: Arc<Queue>,
}

struct Queue {
    works: Mutex<Works>,
    changed: Condvar,
    /// Ends the wait of the thread that runs the tick.
    control: Notifier,
    /// Makes the notifiers of the works.
    handle: NotifiersHandle,
    marked: Arc<Marked>,
    frames: Metrics,
    handles: AtomicUsize,
}

/// The works a notification was made for, since the queue last looked.
struct Marked {
    ids: Mutex<Vec<u64>>,
}

/// The waker of one work's listener.
struct Mark {
    id: u64,
    marked: Arc<Marked>,
}

impl Wake for Mark {
    fn wake(self: Arc<Self>) {
        self.marked.ids.lock().push(self.id);
    }
}

struct Works {
    by_id: BTreeMap<u64, Entry>,
    next_id: u64,
    /// The steps taken, which says who was served longest ago.
    steps: u64,
    /// `None` once the queue is closed.
    notifiers: Option<Notifiers>,
    /// `None` while a thread waits on it.
    ticker: Option<Ticker>,
    /// When the thread that waits on the ticker looks again by itself.
    ticker_until: Option<Instant>,
}

/// What one thread at a time waits for notifications with.
struct Ticker {
    /// `None` where no thread can wait, as on the web.
    tick: Option<Tick>,
    control: Listener,
}

struct Entry {
    key: Option<NodeKey>,
    /// `None` while a thread does a step of it.
    work: Option<Box<dyn BackgroundWork>>,
    notifier: Notifier,
    listener: Listener,
    waker: Waker,
    /// To be asked at the next look.
    is_unasked: bool,
    /// To be asked at this time.
    ask_at: Option<Instant>,
    /// Due at once.
    is_now: bool,
    /// Due at this time.
    deadline: Option<Instant>,
    /// When something is missing.
    runs_out: Option<Instant>,
    /// The number of its latest step.
    served: u64,
    stepped_at: Option<Instant>,
    /// Its node is gone.
    is_removed: bool,
}

impl Entry {
    fn is_due(&self, now: Instant) -> bool {
        self.work.is_some() && (self.is_now || self.deadline.is_some_and(|at| at <= now))
    }

    /// A notification was made for this work.
    fn notified(&mut self, now: Instant) {
        // A work being stepped, or already due, is asked after its step in any case.
        match self.stepped_at.and_then(|at| at.checked_add(MIN_GAP)) {
            Some(earliest) if earliest > now && self.work.is_some() => {
                self.ask_at = Some(earliest);
            }
            _ => self.is_unasked = true,
        }
    }

    /// Asks the work how urgent it is. Returns `false` if it is over.
    #[expect(
        clippy::result_large_err,
        reason = "the Err is a caught panic, a cold path, and boxing it would allocate"
    )]
    fn ask(&mut self, rendered: Frame, now: Instant) -> Result<bool, Payload> {
        let Some(work) = &mut self.work else {
            return Ok(true);
        };
        self.is_unasked = false;
        self.ask_at = None;
        // The waker goes in before the question, so that a notification made while the work
        // answers is not lost. One that waits already is what is being answered.
        let mut cx = Context::from_waker(&self.waker);
        if pin!(self.listener.notified()).poll(&mut cx).is_ready()
            && pin!(self.listener.notified()).poll(&mut cx).is_ready()
        {
            self.is_unasked = true;
        }
        let notifier = &self.notifier;
        let due = catch(|| work.due(&mut WorkContext::new(rendered, notifier)))?;
        let after = |time: Duration| now.checked_add(time.min(FOREVER)).unwrap_or(now);
        let at = |time: Seconds| {
            after(Duration::try_from_secs_f64(time.get().max(0.0)).unwrap_or(FOREVER))
        };
        match due {
            Due::Now { runs_out } => {
                self.is_now = true;
                self.runs_out = Some(at(runs_out));
            }
            Due::After { wait, runs_out } => {
                let wait = after(wait);
                self.is_now = false;
                self.deadline = Some(self.deadline.map_or(wait, |old| old.min(wait)));
                self.runs_out = runs_out.map(at);
            }
            Due::Done => return Ok(false),
        }
        Ok(true)
    }
}

/// A step to take.
struct Job {
    id: u64,
    key: Option<NodeKey>,
    work: Box<dyn BackgroundWork>,
    notifier: Notifier,
}

/// What a look at the works found.
struct Look {
    job: Option<Job>,
    /// Whether another work is due too.
    has_more: bool,
    /// When to look again without a notification.
    until: Instant,
    /// Works to drop outside the lock.
    over: Vec<Entry>,
    panicked: Vec<(Option<NodeKey>, Payload)>,
}

impl Look {
    fn has_something(&self) -> bool {
        self.job.is_some() || !self.over.is_empty() || !self.panicked.is_empty()
    }
}

type Report<'a> = dyn FnMut(Option<NodeKey>, WorkError) + 'a;

/// Drops a value of the app's, whose drop may panic.
fn discard<T>(value: T) {
    if let Err(payload) = catch(|| drop(value)) {
        // The payload of that panic could panic again in its own drop.
        let _ = catch(|| drop(payload));
    }
}

fn report_panic(report: &mut Report<'_>, key: Option<NodeKey>, payload: Payload) {
    let error = WorkError::new(format!("the work panicked: {}", payload.message()));
    discard(payload);
    if let Err(payload) = catch(|| report(key, error)) {
        discard(payload);
    }
}

impl Queue {
    fn rendered(&self) -> Frame {
        Frame::new(self.frames.frames_rendered())
    }

    /// Asks every work that is to be asked, and takes the one whose step is due that runs out
    /// first, of equals the one served longest ago.
    fn look(&self, works: &mut Works) -> Look {
        let now = Instant::now();
        let rendered = self.rendered();
        let marked = std::mem::take(&mut *self.marked.ids.lock());
        for id in marked {
            if let Some(entry) = works.by_id.get_mut(&id) {
                entry.notified(now);
            }
        }
        let mut over = Vec::new();
        let mut panicked = Vec::new();
        for (&id, entry) in &mut works.by_id {
            if entry.work.is_none() {
                continue;
            }
            if entry.is_removed {
                over.push(id);
            } else if entry.is_unasked || entry.ask_at.is_some_and(|at| at <= now) {
                match entry.ask(rendered, now) {
                    Ok(true) => {}
                    Ok(false) => over.push(id),
                    Err(payload) => {
                        over.push(id);
                        panicked.push((entry.key, payload));
                    }
                }
            }
        }
        let over = over
            .into_iter()
            .filter_map(|id| works.by_id.remove(&id))
            .collect();

        let far = now + FOREVER;
        let mut due = 0_usize;
        let mut first: Option<(Instant, u64, u64)> = None;
        let mut until = far;
        for (&id, entry) in &works.by_id {
            if entry.is_due(now) {
                due += 1;
                let rank = (entry.runs_out.unwrap_or(far), entry.served, id);
                first = Some(first.map_or(rank, |old| old.min(rank)));
            } else if entry.work.is_some() {
                let next = [entry.ask_at, entry.deadline];
                until = next.into_iter().flatten().fold(until, Instant::min);
                if entry.is_unasked {
                    until = now;
                }
            }
        }
        let job = first.and_then(|(_, _, id)| {
            let entry = works.by_id.get_mut(&id)?;
            let work = entry.work.take()?;
            entry.is_now = false;
            entry.deadline = None;
            entry.ask_at = None;
            Some(Job {
                id,
                key: entry.key,
                work,
                notifier: entry.notifier.clone(),
            })
        });
        Look {
            job,
            has_more: due > 1,
            until,
            over,
            panicked,
        }
    }

    /// Does one step of a job and puts its work back.
    fn step(&self, job: Job, report: &mut Report<'_>) {
        let Job {
            id,
            key,
            mut work,
            notifier,
        } = job;
        let rendered = self.rendered();
        let result = catch(|| work.step(&mut WorkContext::new(rendered, &notifier)));
        let mut panicked = None;
        let mut gone = None;
        let error = match result {
            Ok(result) => result.err(),
            Err(payload) => {
                panicked = Some(payload);
                None
            }
        };
        let mut work = Some(work);
        {
            let mut works = self.works.lock();
            works.steps += 1;
            let steps = works.steps;
            let is_over =
                panicked.is_some() || works.by_id.get(&id).is_some_and(|entry| entry.is_removed);
            if is_over {
                gone = works.by_id.remove(&id);
            } else if let Some(entry) = works.by_id.get_mut(&id) {
                let now = Instant::now();
                entry.work = work.take();
                entry.served = steps;
                entry.stepped_at = Some(now);
                match entry.ask(self.rendered(), now) {
                    Ok(true) => {}
                    Ok(false) => gone = works.by_id.remove(&id),
                    Err(payload) => {
                        gone = works.by_id.remove(&id);
                        panicked = Some(payload);
                    }
                }
            }
        }
        // A work removed while it was stepped is still here, and one that the queue dropped
        // while it was stepped.
        discard(work);
        discard(gone);
        if let Some(error) = error
            && let Err(payload) = catch(|| report(key, error))
        {
            discard(payload);
        }
        if let Some(payload) = panicked {
            report_panic(report, key, payload);
        }
    }

    /// Drops what a look found over, reports what panicked, and takes the step.
    fn act(&self, look: Look, report: &mut Report<'_>) {
        for entry in look.over {
            discard(entry);
        }
        for (key, payload) in look.panicked {
            report_panic(report, key, payload);
        }
        if let Some(job) = look.job {
            self.step(job, report);
        }
    }

    /// Passes on what must be seen by the threads that wait, before this thread is busy.
    fn hand_on(&self, works: &Works, look: &Look) {
        if !look.has_something() {
            return;
        }
        // One takes the tick, or the next job.
        if look.has_more || works.ticker.is_some() {
            self.changed.notify_one();
        }
        // The one with the tick would sleep past something.
        if works.ticker_until.is_some_and(|at| look.until < at) {
            self.control.notify();
        }
    }

    /// Waits for a notification on `ticker`, at most until `until`.
    fn tick(&self, ticker: &mut Ticker, until: Instant) {
        let mut cx = Context::from_waker(Waker::noop());
        // Something changed since the last look.
        if pin!(ticker.control.notified()).poll(&mut cx).is_ready() {
            return;
        }
        if let Some(tick) = &mut ticker.tick {
            // It returns `false` once the queue is closed, which the caller sees itself.
            let _ = tick.run_once(until.saturating_duration_since(Instant::now()));
        }
    }

    fn serve(&self, report: &mut Report<'_>) {
        loop {
            let mut works = self.works.lock();
            if works.notifiers.is_none() {
                return;
            }
            let look = self.look(&mut works);
            if look.has_something() {
                self.hand_on(&works, &look);
                drop(works);
                self.act(look, report);
                continue;
            }
            match works.ticker.take() {
                Some(mut ticker) => {
                    works.ticker_until = Some(look.until);
                    drop(works);
                    self.tick(&mut ticker, look.until);
                    let mut works = self.works.lock();
                    works.ticker_until = None;
                    works.ticker = Some(ticker);
                }
                None => {
                    let wait = look.until.saturating_duration_since(Instant::now());
                    drop(self.changed.wait_timeout(works, wait));
                }
            }
        }
    }

    /// Calls the wakers of the works that were notified, without waiting.
    fn collect_notifications(&self) {
        let mut works = self.works.lock();
        let Some(mut ticker) = works.ticker.take() else {
            // A thread waits on it, which does this.
            return;
        };
        if ticker.tick.is_none() {
            // With no thread to tick, the caller does.
            if let Some(notifiers) = &works.notifiers {
                notifiers.tick();
            }
        }
        drop(works);
        if let Some(tick) = &mut ticker.tick {
            let _ = tick.run_once(Duration::ZERO);
        }
        self.works.lock().ticker = Some(ticker);
    }

    fn add(
        &self,
        key: Option<NodeKey>,
        work: Box<dyn BackgroundWork>,
        (notifier, listener): (Notifier, Listener),
    ) -> Option<u64> {
        let mut works = self.works.lock();
        if works.notifiers.is_none() {
            drop(works);
            discard(work);
            return None;
        }
        works.next_id += 1;
        let id = works.next_id;
        let marked = Arc::clone(&self.marked);
        let entry = Entry {
            key,
            work: Some(work),
            notifier,
            listener,
            waker: Waker::from(Arc::new(Mark { id, marked })),
            is_unasked: true,
            ask_at: None,
            is_now: false,
            deadline: None,
            runs_out: None,
            served: 0,
            stepped_at: None,
            is_removed: false,
        };
        works.by_id.insert(id, entry);
        self.wake(works);
        Some(id)
    }

    /// Makes a waiting thread look again.
    fn wake(&self, works: MutexGuard<'_, Works>) {
        drop(works);
        self.control.notify();
        self.changed.notify_one();
    }

    fn close(&self) {
        let (entries, notifiers) = {
            let mut works = self.works.lock();
            (std::mem::take(&mut works.by_id), works.notifiers.take())
        };
        // Dropping the set ends the wait of the thread with the tick.
        drop(notifiers);
        self.changed.notify_all();
        for entry in entries.into_values() {
            discard(entry);
        }
    }
}

impl WorkSender {
    /// Returns both ends of the queue of a graph whose renderer writes `frames`.
    pub(crate) fn pair(frames: Metrics) -> (Self, WorkQueue) {
        let (notifiers, tick) = Notifiers::new();
        let (control, listener) = notifiers.notifier();
        let handle = notifiers.handle();
        let queue = Arc::new(Queue {
            works: Mutex::new(Works {
                by_id: BTreeMap::new(),
                next_id: 0,
                steps: 0,
                notifiers: Some(notifiers),
                ticker: Some(Ticker {
                    tick,
                    control: listener,
                }),
                ticker_until: None,
            }),
            changed: Condvar::new(),
            control,
            handle,
            marked: Arc::new(Marked {
                ids: Mutex::new(Vec::new()),
            }),
            frames,
            handles: AtomicUsize::new(1),
        });
        let handle = WorkQueue {
            queue: Arc::clone(&queue),
        };
        (Self { queue }, handle)
    }

    /// Makes the notifiers of the works.
    pub(crate) fn notifiers(&self) -> &NotifiersHandle {
        &self.queue.handle
    }

    /// Adds the work of the node `key`, with the notifier its `prepare` asked for if it did, and
    /// returns what [`remove`](Self::remove) takes, or
    /// `None` if the queue is closed.
    pub(crate) fn add(
        &self,
        key: NodeKey,
        work: Box<dyn BackgroundWork>,
        notifier: Option<(Notifier, Listener)>,
    ) -> Option<u64> {
        let notifier = notifier.unwrap_or_else(|| self.queue.handle.notifier());
        self.queue.add(Some(key), work, notifier)
    }

    /// Has the work `id` dropped by a thread that serves: its drop is code of the app, which must
    /// not run inside an edit of the graph.
    pub(crate) fn remove(&self, id: u64) {
        let mut works = self.queue.works.lock();
        if let Some(entry) = works.by_id.get_mut(&id) {
            entry.is_removed = true;
            self.queue.wake(works);
        }
    }
}

impl Drop for WorkSender {
    fn drop(&mut self) {
        self.queue.close();
    }
}

impl WorkQueue {
    /// Adds work that belongs to no node, such as loading an instrument. It is dropped once it
    /// says [`Due::Done`].
    ///
    /// Returns the notifier of the work, the one it gets as [`WorkContext::notifier`]: give it to
    /// whatever changes what the work must do. A closed queue drops the work at once, and returns
    /// a notifier that is [closed](Notifier::is_closed).
    ///
    /// See [`WorkQueue`] for an example.
    ///
    /// [`WorkContext::notifier`]: crate::WorkContext::notifier
    pub fn add(&self, work: Box<dyn BackgroundWork>) -> Notifier {
        let (notifier, listener) = self.queue.handle.notifier();
        self.queue.add(None, work, (notifier.clone(), listener));
        notifier
    }

    /// Serves the queue on this thread, and returns when the queue is closed: by
    /// [`close`](Self::close), or because the graph is dropped.
    ///
    /// Call it on as many threads as should work. One of those with nothing to do waits for
    /// notifications, and hands that on to another before it takes a step.
    ///
    /// `report` gets each error a work returns, with the key of its node, or `None` for work you
    /// [added](Self::add). A work that panics is reported the same way and dropped; the others go
    /// on.
    ///
    /// It blocks, so it is not for a web page: use [`run_for`](Self::run_for) there. See
    /// [`WorkQueue`] for an example.
    pub fn run(&self, mut report: impl FnMut(Option<NodeKey>, WorkError)) {
        self.queue.serve(&mut report);
    }

    /// Takes the steps that are due, until none is or `budget` has passed, without ever waiting.
    ///
    /// Use it where no thread may block, such as once per frame of a web page. The budget is
    /// looked at between steps, so one slow step overruns it.
    ///
    /// Returns how long nothing is due unless something is notified, which is zero when the
    /// budget ran out first. A closed queue returns at once.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::time::Duration;
    /// use tutti_graph::Graph;
    ///
    /// let parts = Graph::<f32>::builder().workers(0).build()?;
    /// let idle = parts.work.run_for(Duration::from_millis(4), |key, error| {
    ///     eprintln!("{key:?}: {error}");
    /// });
    /// assert!(idle > Duration::ZERO); // Nothing to do yet.
    /// # Ok::<(), tutti_graph::GraphBuildError>(())
    /// ```
    pub fn run_for(
        &self,
        budget: Duration,
        mut report: impl FnMut(Option<NodeKey>, WorkError),
    ) -> Duration {
        let start = Instant::now();
        loop {
            self.queue.collect_notifications();
            let mut works = self.queue.works.lock();
            let look = self.queue.look(&mut works);
            self.queue.hand_on(&works, &look);
            drop(works);
            let has_job = look.job.is_some();
            let until = look.until;
            self.queue.act(look, &mut report);
            if !has_job {
                return until.saturating_duration_since(Instant::now());
            }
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

impl Clone for WorkQueue {
    fn clone(&self) -> Self {
        self.queue.handles.fetch_add(1, Ordering::Relaxed);
        Self {
            queue: Arc::clone(&self.queue),
        }
    }
}

impl Drop for WorkQueue {
    fn drop(&mut self) {
        if self.queue.handles.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.queue.close();
        }
    }
}

impl core::fmt::Debug for WorkQueue {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("WorkQueue")
            .field("works", &self.queue.works.lock().by_id.len())
            .finish_non_exhaustive()
    }
}
