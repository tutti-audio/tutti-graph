//! [`WorkQueue`], which does the background work of all nodes on threads of the app.
//!
//! # Who waits for what
//!
//! Every work has its own notifier and [`Listener`], with a waker that only marks that work. One
//! thread at a time runs the [`Tick`] that calls those wakers, and the others wait on a condition
//! variable. A thread that takes a step while another waits wakes it, so that it takes the tick.
//!
//! Code of another crate never runs under a lock: [`BackgroundWork::due`] and
//! [`BackgroundWork::step`] run with the work taken out of the queue, and the drop of a work, a
//! listener or an error and the report of an error run after. So each of them may call the queue.
//!
//! # Lock order
//!
//! `works` is the queue's lock. `marked` and `listeners` are leaves: a waker takes the first and
//! nothing else, and only notifications are made under the second.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::MutexGuard;
use std::sync::Weak;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::task::{Context, Wake, Waker};
use std::time::Duration;

use tutti_graph_node::{BackgroundWork, Due, WorkContext, WorkError};
use tutti_graph_render::Metrics;
use tutti_graph_spec::NodeKey;
use tutti_rt_lock::{Condvar, Mutex};
use tutti_rt_notify::{Listener, Notifier, Notifiers, NotifiersHandle, Tick};
use tutti_rt_panic::{Payload, catch};
use tutti_rt_seqlock::Generation;
use tutti_units::{Frame, Seconds};
use web_time::Instant;

/// A wait that is as good as for ever.
const FOREVER: Duration = Duration::from_secs(3600);
/// A notification asks a work no sooner than this after its last step ended, and a step that
/// failed is followed by nothing for this long.
const MIN_GAP: Duration = Duration::from_millis(10);
/// A step that is due because its time has passed ranks no further off than this after that time,
/// so that works that are always urgent cannot keep it waiting for ever.
const AGING: Duration = Duration::from_millis(100);

/// The background work of the nodes of a graph, and whatever else you [add](Self::add).
///
/// [`GraphBuilder::build`](crate::GraphBuilder::build) returns one beside the graph. A node's work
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
/// struct Waits;
///
/// impl BackgroundWork for Waits {
///     fn due(&mut self, _: &mut WorkContext<'_>) -> Due {
///         Due::After { wait: Duration::from_secs(60), runs_out: None }
///     }
///
///     fn step(&mut self, _: &mut WorkContext<'_>) -> Result<(), WorkError> {
///         Ok(())
///     }
/// }
///
/// let parts = Graph::<f32>::builder().workers(0).build()?;
/// let added = parts.work.add(Box::new(Waits));
/// added.notifier().notify(); // It is asked again.
/// assert!(!added.is_finished());
///
/// added.cancel();
/// parts.work.run_for(Duration::from_millis(1), |_, _| {}); // A thread that serves drops it.
/// assert!(added.is_finished());
/// # Ok::<(), tutti_graph::GraphBuildError>(())
/// ```
pub struct WorkHandle {
    queue: Weak<Queue>,
    /// `None` if the queue was closed.
    id: Option<u64>,
    notifier: Notifier,
    is_over: Arc<AtomicBool>,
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
        if let (Some(queue), Some(id)) = (self.queue.upgrade(), self.id) {
            queue.cancel(id);
        }
    }

    /// Returns whether the work is dropped, for whatever reason.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.is_over.load(Ordering::Acquire)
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
    works: Mutex<Works>,
    changed: Condvar,
    /// Ends the wait of the thread that runs the tick.
    control: Notifier,
    /// Makes the notifiers of the works.
    handle: NotifiersHandle,
    marked: Arc<Marked>,
    listeners: Arc<Listeners>,
    frames: Metrics,
    handles: AtomicUsize,
}

/// Who is told that the renderer took a commit, or that what a graph is ready for may have
/// changed.
#[derive(Default)]
struct Listeners {
    notifiers: Mutex<Vec<Notifier>>,
}

impl Listeners {
    fn notify(&self) {
        let notifiers = self.notifiers.lock();
        notifiers.iter().for_each(Notifier::notify);
    }
}

/// Says that a work is gone, when it is dropped with its entry.
struct Alive {
    is_over: Arc<AtomicBool>,
    /// Told of the work of a node.
    listeners: Option<Arc<Listeners>>,
}

impl Drop for Alive {
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::Release);
        if let Some(listeners) = &self.listeners {
            listeners.notify();
        }
    }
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
    /// `None` while a thread asks it or does a step of it.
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
    /// The commit that takes its node out, once one is made.
    leaves: Option<Generation>,
    is_cancelled: bool,
    /// Dropped after the work, so that whatever it held is let go of by then.
    _alive: Alive,
}

impl Entry {
    fn is_due(&self, now: Instant) -> bool {
        self.work.is_some() && (self.is_now || self.deadline.is_some_and(|at| at <= now))
    }

    /// Whether the work is to be dropped, with the renderer at `running`.
    fn is_over(&self, running: Generation) -> bool {
        self.is_cancelled || self.leaves.is_some_and(|at| running.has_reached(at))
    }

    /// A notification was made for this work.
    fn notified(&mut self, now: Instant) {
        match self.stepped_at.and_then(|at| at.checked_add(MIN_GAP)) {
            Some(earliest) if earliest > now => self.ask_at = Some(earliest),
            _ => self.is_unasked = true,
        }
    }

    /// When the thread that waits must look at it again.
    fn next_look(&self, now: Instant) -> Option<Instant> {
        if self.is_unasked || self.is_now {
            return Some(now);
        }
        [self.ask_at, self.deadline].into_iter().flatten().min()
    }

    /// Takes the work out to ask it, with the waker in place so that a notification made while it
    /// answers is not lost.
    fn take_to_ask(&mut self) -> Option<Ask> {
        let work = self.work.take()?;
        self.is_unasked = false;
        self.ask_at = None;
        // A notification that waits already is what is being answered.
        let mut cx = Context::from_waker(&self.waker);
        if pin!(self.listener.notified()).poll(&mut cx).is_ready()
            && pin!(self.listener.notified()).poll(&mut cx).is_ready()
        {
            self.is_unasked = true;
        }
        Some(Ask {
            id: 0,
            work,
            notifier: self.notifier.clone(),
        })
    }

    /// Notes what the work answered at `now`.
    fn note(&mut self, due: Due, now: Instant) {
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
            Due::Done => {}
        }
    }

    /// Where the step stands among the due ones: the sooner, the earlier it is taken.
    fn rank(&self, far: Instant) -> Instant {
        let runs_out = self.runs_out.unwrap_or(far);
        match self.deadline {
            Some(deadline) if !self.is_now => {
                runs_out.min(deadline.checked_add(AGING).unwrap_or(far))
            }
            _ => runs_out,
        }
    }
}

/// A work to ask.
struct Ask {
    id: u64,
    work: Box<dyn BackgroundWork>,
    notifier: Notifier,
}

/// A step to take.
struct Job {
    id: u64,
    key: Option<NodeKey>,
    work: Box<dyn BackgroundWork>,
    notifier: Notifier,
}

/// Works taken out to be asked.
struct Asks {
    asks: Vec<Ask>,
    /// When they were taken, which is what their answers count from.
    now: Instant,
    /// Works to drop outside the lock.
    over: Vec<Entry>,
}

/// What there is to do once every asked work has answered.
struct Choice {
    job: Option<Job>,
    /// Whether another work is due too.
    has_more: bool,
    /// When to look again without a notification.
    until: Instant,
}

type Report<'a> = dyn FnMut(Option<NodeKey>, WorkError) + 'a;

/// Drops a value of the app's, whose drop may panic.
pub(crate) fn discard<T>(value: T) {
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

    /// Takes out the works that are to be asked, and those that are to be dropped.
    fn take_asks(&self, works: &mut Works) -> Asks {
        let now = Instant::now();
        let running = self.frames.running().generation;
        let marked = std::mem::take(&mut *self.marked.ids.lock());
        for id in marked {
            if let Some(entry) = works.by_id.get_mut(&id) {
                entry.notified(now);
            }
        }
        let mut over = Vec::new();
        let mut asks = Vec::new();
        for (&id, entry) in &mut works.by_id {
            if entry.work.is_none() {
                continue;
            }
            if entry.is_over(running) {
                over.push(id);
            } else if (entry.is_unasked || entry.ask_at.is_some_and(|at| at <= now))
                && let Some(ask) = entry.take_to_ask()
            {
                asks.push(Ask { id, ..ask });
            }
        }
        let over = over
            .into_iter()
            .filter_map(|id| works.by_id.remove(&id))
            .collect();
        Asks { asks, now, over }
    }

    /// Takes the due step that runs out first, of equals the one served longest ago.
    fn choose(&self, works: &mut Works) -> Choice {
        let now = Instant::now();
        let running = self.frames.running().generation;
        let far = now + FOREVER;
        let mut due = 0_usize;
        let mut first: Option<(Instant, u64, u64)> = None;
        let mut until = far;
        for (&id, entry) in &works.by_id {
            if entry.work.is_some() && entry.is_over(running) {
                // Cancelled, or left behind, since the works to drop were taken out.
                until = now;
            } else if entry.is_due(now) {
                due += 1;
                let rank = (entry.rank(far), entry.served, id);
                first = Some(first.map_or(rank, |old| old.min(rank)));
            } else if entry.work.is_some() {
                until = entry.next_look(now).map_or(until, |next| next.min(until));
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
        Choice {
            job,
            has_more: due > 1,
            until,
        }
    }

    /// Wakes the thread that waits on the ticker if it would sleep past `entry`. A thread that
    /// does not wait, such as one in `run_for`, has nobody else to tell it.
    fn tell_ticker(&self, works_until: Option<Instant>, entry: &Entry) {
        let now = Instant::now();
        let next = entry.next_look(now);
        if works_until.is_some_and(|until| next.is_some_and(|next| next < until)) {
            self.control.notify();
        }
    }

    /// Asks each work how urgent it is and puts it back, and then drops what was taken out to be
    /// dropped. In this order, as a drop can be slow and no other thread has a work before it is
    /// back.
    fn ask(&self, Asks { asks, now, over }: Asks, report: &mut Report<'_>) {
        if asks.is_empty() {
            for entry in over {
                discard(entry);
            }
            return;
        }
        let rendered = self.rendered();
        let answers: Vec<_> = asks
            .into_iter()
            .map(|mut ask| {
                let (work, notifier) = (&mut ask.work, &ask.notifier);
                let due = catch(|| work.due(&mut WorkContext::new(rendered, notifier)));
                (ask, due)
            })
            .collect();
        let mut gone = Vec::new();
        let mut left = Vec::new();
        let mut panicked = Vec::new();
        let mut is_of_a_node = false;
        {
            let mut works = self.works.lock();
            let until = works.ticker_until;
            let running = self.frames.running().generation;
            for (ask, due) in answers {
                let id = ask.id;
                let Some(entry) = works.by_id.get_mut(&id) else {
                    // The queue was closed meanwhile.
                    left.push(ask.work);
                    continue;
                };
                is_of_a_node |= entry.key.is_some();
                entry.work = Some(ask.work);
                let is_over = match due {
                    Ok(Due::Done) => true,
                    Ok(due) => {
                        entry.note(due, now);
                        entry.is_over(running)
                    }
                    Err(payload) => {
                        panicked.push((entry.key, payload));
                        true
                    }
                };
                if is_over {
                    gone.extend(works.by_id.remove(&id));
                } else {
                    self.tell_ticker(until, entry);
                }
            }
        }
        for work in left {
            discard(work);
        }
        for entry in over.into_iter().chain(gone) {
            discard(entry);
        }
        // A node may have become ready by what made its work worth asking.
        if is_of_a_node {
            self.listeners.notify();
        }
        for (key, payload) in panicked {
            report_panic(report, key, payload);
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
        let failed = error.is_some();
        {
            let mut works = self.works.lock();
            works.steps += 1;
            let steps = works.steps;
            let until = works.ticker_until;
            let running = self.frames.running().generation;
            let is_over = panicked.is_some()
                || works
                    .by_id
                    .get(&id)
                    .is_some_and(|entry| entry.is_over(running));
            if is_over {
                gone = works.by_id.remove(&id);
            } else if let Some(entry) = works.by_id.get_mut(&id) {
                let now = Instant::now();
                entry.work = work.take();
                entry.served = steps;
                entry.stepped_at = Some(now);
                // It is asked at once, or a while after a failure, which may well come again.
                entry.is_unasked = !failed;
                entry.ask_at = now.checked_add(MIN_GAP).filter(|_| failed);
                self.tell_ticker(until, entry);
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

    /// Has another thread that waits take the ticker, or the next job, before this one is busy.
    fn hand_on(&self, works: &Works, has_more: bool) {
        if has_more || works.ticker.is_some() {
            self.changed.notify_one();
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
            // Here too, and not only while waiting: a thread that always finds a step to take
            // never waits.
            self.collect_notifications();
            let mut works = self.works.lock();
            if works.notifiers.is_none() {
                return;
            }
            let asks = self.take_asks(&mut works);
            if !asks.asks.is_empty() || !asks.over.is_empty() {
                // Every answer is in before a step is chosen. The answers and the drops may take
                // long, so another thread takes the ticker meanwhile.
                if works.ticker.is_some() {
                    self.changed.notify_one();
                }
                drop(works);
                self.ask(asks, report);
                works = self.works.lock();
                if works.notifiers.is_none() {
                    return;
                }
            }
            let Choice {
                job,
                has_more,
                until,
            } = self.choose(&mut works);
            if let Some(job) = job {
                self.hand_on(&works, has_more);
                drop(works);
                self.step(job, report);
                continue;
            }
            match works.ticker.take() {
                Some(mut ticker) => {
                    works.ticker_until = Some(until);
                    drop(works);
                    self.tick(&mut ticker, until);
                    let mut works = self.works.lock();
                    works.ticker_until = None;
                    works.ticker = Some(ticker);
                }
                None => {
                    let wait = until.saturating_duration_since(Instant::now());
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
        is_over: Arc<AtomicBool>,
    ) -> Option<u64> {
        let alive = Alive {
            is_over,
            listeners: key.map(|_| Arc::clone(&self.listeners)),
        };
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
            leaves: None,
            is_cancelled: false,
            _alive: alive,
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

    fn cancel(&self, id: u64) {
        let mut works = self.works.lock();
        if let Some(entry) = works.by_id.get_mut(&id) {
            entry.is_cancelled = true;
            self.wake(works);
        }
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
            listeners: Arc::default(),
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

    /// Adds `notifier` to those told of commits taken and of readiness.
    pub(crate) fn add_listener(&self, notifier: Notifier) {
        let mut listeners = self.queue.listeners.notifiers.lock();
        listeners.retain(|listener| !listener.is_closed());
        listeners.push(notifier);
    }

    /// Returns what the renderer notifies when it takes a commit: the queue, which drops the work
    /// of the nodes that left, and the listeners.
    pub(crate) fn taken_notifiers(&self) -> Box<[Notifier]> {
        let mut listeners = self.queue.listeners.notifiers.lock();
        listeners.retain(|listener| !listener.is_closed());
        std::iter::once(&self.queue.control)
            .chain(listeners.iter())
            .cloned()
            .collect()
    }

    /// Adds the work of the node `key`, with the notifier its `prepare` asked for if it did, and
    /// returns what [`leave`](Self::leave) takes, or `None` if the queue is closed. `is_over` is
    /// set once the work is gone.
    pub(crate) fn add(
        &self,
        key: NodeKey,
        work: Box<dyn BackgroundWork>,
        notifier: Option<(Notifier, Listener)>,
        is_over: Arc<AtomicBool>,
    ) -> Option<u64> {
        let notifier = notifier.unwrap_or_else(|| self.queue.handle.notifier());
        self.queue.add(Some(key), work, notifier, is_over)
    }

    /// Has a thread that serves drop the work of every node that was to leave with a commit,
    /// when no renderer is left to take one.
    pub(crate) fn drop_leaving(&self) {
        let mut works = self.queue.works.lock();
        for entry in works.by_id.values_mut() {
            entry.is_cancelled |= entry.leaves.is_some();
        }
        self.queue.wake(works);
    }

    /// Has the work `id` dropped, by a thread that serves, once the renderer has taken the commit
    /// `at`: its drop is code of the app, which must not run inside an edit of the graph. Call it
    /// before that commit is sent, so that its taking finds this.
    pub(crate) fn leave(&self, id: u64, at: Generation) {
        if let Some(entry) = self.queue.works.lock().by_id.get_mut(&id) {
            entry.leaves = Some(at);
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
    /// says [`Due::Done`], or once the returned handle [cancels](WorkHandle::cancel) it.
    ///
    /// A closed queue drops it at once, and the handle says it is finished. See [`WorkHandle`] for
    /// an example.
    pub fn add(&self, work: Box<dyn BackgroundWork>) -> WorkHandle {
        let (notifier, listener) = self.queue.handle.notifier();
        let is_over = Arc::new(AtomicBool::new(false));
        let pair = (notifier.clone(), listener);
        let id = self.queue.add(None, work, pair, Arc::clone(&is_over));
        WorkHandle {
            queue: Arc::downgrade(&self.queue),
            id,
            notifier,
            is_over,
        }
    }

    /// Serves the queue on this thread, and returns when the queue is closed: by
    /// [`close`](Self::close), or because the graph is dropped.
    ///
    /// Call it on as many threads as should work. A thread looks for notifications before each
    /// step it takes, and one of those with nothing to do waits for them. So they are seen while
    /// every thread is busy with a step only once one of those steps ends.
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
            // A thread in `run` that found the ticker gone waits without it, and this thread
            // will not wait on it.
            self.queue.changed.notify_one();
            let asks = self.queue.take_asks(&mut self.queue.works.lock());
            self.queue.ask(asks, &mut report);
            let mut works = self.queue.works.lock();
            let Choice {
                job,
                has_more,
                until,
            } = self.queue.choose(&mut works);
            let Some(job) = job else {
                return until.saturating_duration_since(Instant::now());
            };
            self.queue.hand_on(&works, has_more);
            drop(works);
            self.queue.step(job, &mut report);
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
