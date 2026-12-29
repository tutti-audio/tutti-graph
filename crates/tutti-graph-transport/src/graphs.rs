//! [`Graphs`]: what the tickets of the commits say of the graphs that may run.

use tutti_graph_node::Commit;
use tutti_rt_seqlock::Generation;
use tutti_units::Samples;

/// A graph that was sent to the renderer.
#[derive(Clone, Copy, Debug)]
struct Sent {
    generation: Generation,
    latency: Samples,
}

/// The latency of a graph that may have been sent, with no ticket to ask after it by.
#[derive(Clone, Copy, Debug)]
struct Uncertain {
    latency: Samples,
    /// Once this ticket runs, that graph runs no more. `None` until a graph is sent after it.
    until: Option<Generation>,
}

/// The graphs that may run: the one the renderer runs, the one it takes and the newest sent.
///
/// The renderer takes one graph at a time and notes it as running before it can receive the one
/// after it, so there are never more. Tickets are compared with
/// [`has_reached`](Generation::has_reached), and only the ticket that runs makes a graph the
/// running one, but for the second row:
///
/// | event | what changes |
/// |---|---|
/// | a commit sends `g` in the place of the waiting one | waiting = `g` |
/// | a commit sends `g` and replaces nothing | a set taking becomes running; taking = waiting; waiting = `g` |
/// | a commit returns a ticket already known | nothing: it had nothing to send |
/// | a commit sends `g` in the place of a ticket not known | waiting = `g`; the waiting one before may have been taken, so it is uncertain until `g` runs |
/// | a commit fails | nothing |
/// | a commit panics | uncertain = the longer of it and the latency given |
/// | the waiting one runs | running = waiting; nothing is taken or waits |
/// | the one taken runs, and not the waiting one | running = taking; nothing is taken |
/// | a ticket sent after the panic runs | nothing is uncertain |
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Graphs {
    /// `None` until the renderer is seen to run one.
    running: Option<Sent>,
    /// Sent, and not replaced by the one after it.
    taking: Option<Sent>,
    /// The newest sent.
    waiting: Option<Sent>,
    uncertain: Option<Uncertain>,
}

impl Graphs {
    /// Returns the longest latency of the graphs that may run.
    pub(crate) fn latency(&self) -> Samples {
        let sent = [self.running, self.taking, self.waiting];
        let sent = sent.into_iter().flatten().map(|sent| sent.latency);
        let uncertain = self.uncertain.map(|uncertain| uncertain.latency);
        sent.chain(uncertain).max().unwrap_or(Samples::ZERO)
    }

    /// Returns whether the renderer has been seen to run one of these graphs.
    pub(crate) fn has_running(&self) -> bool {
        self.running.is_some()
    }

    /// Returns the latency of the newest graph sent, or zero before the first.
    pub(crate) fn newest_latency(&self) -> Samples {
        let newest = self.waiting.or(self.taking).or(self.running);
        newest.map_or(Samples::ZERO, |sent| sent.latency)
    }

    /// Enters what a commit of a graph with `latency` returned.
    pub(crate) fn enter(&mut self, commit: Commit, latency: Samples) {
        let generation = commit.generation;
        let known = [self.running, self.taking, self.waiting];
        if known
            .into_iter()
            .flatten()
            .any(|sent| sent.generation == generation)
        {
            return;
        }
        if let Some(uncertain) = &mut self.uncertain {
            uncertain.until.get_or_insert(generation);
        }
        match (commit.replaced, self.waiting) {
            // The waiting one never runs.
            (Some(replaced), Some(waiting)) if replaced == waiting.generation => {}
            // What it replaced was not entered here, as after a commit that panicked.
            (Some(_), Some(waiting)) => {
                self.uncertain = Some(Uncertain {
                    latency: self.longer_than_uncertain(waiting.latency),
                    until: Some(generation),
                });
            }
            _ => {
                self.running = self.taking.or(self.running);
                self.taking = self.waiting;
            }
        }
        self.waiting = Some(Sent {
            generation,
            latency,
        });
    }

    /// Enters that a commit of a graph with `latency` panicked, so that it may have been sent.
    pub(crate) fn enter_panic(&mut self, latency: Samples) {
        self.uncertain = Some(Uncertain {
            latency: self.longer_than_uncertain(latency),
            until: None,
        });
    }

    /// Enters that the renderer runs the graph of the ticket `running`, or a later one.
    pub(crate) fn enter_running(&mut self, running: Generation) {
        let runs = |sent: Option<Sent>| sent.filter(|sent| running.has_reached(sent.generation));
        if let Some(waiting) = runs(self.waiting) {
            (self.running, self.taking, self.waiting) = (Some(waiting), None, None);
        } else if let Some(taking) = runs(self.taking) {
            (self.running, self.taking) = (Some(taking), None);
        }
        let until = self.uncertain.and_then(|uncertain| uncertain.until);
        if until.is_some_and(|until| running.has_reached(until)) {
            self.uncertain = None;
        }
    }

    fn longer_than_uncertain(&self, latency: Samples) -> Samples {
        self.uncertain
            .map_or(latency, |uncertain| uncertain.latency.max(latency))
    }
}
