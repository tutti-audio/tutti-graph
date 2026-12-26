//! [`NodeState`], which a node keeps across blocks and instances, and [`NodeMetrics`], which
//! other threads read of it.

use std::sync::Arc;
use tutti_buffers::Float;
use tutti_graph_node::{Declaration, Processor};
use tutti_graph_pool::ExclusiveCell;
use tutti_rt_metrics::{Counter, CounterWriter, Gauge, GaugeWriter, counter, gauge};
use tutti_rt_panic::{Fuse, Payload};
use tutti_units::{Frame, Seconds};

/// What one node keeps across every change of the graph: its processor and its measurements.
///
/// Wrap it in a [`NodeHandle`] with [`into_handle`](Self::into_handle). Keep the handle for as long
/// as the node exists; each [`Instance`](crate::Instance) that runs the node holds a clone.
pub struct NodeState<F: Float> {
    pub(crate) processor: Box<dyn Processor<F>>,
    pub(crate) fuse: Fuse,
    /// The payload of the panic that blew the fuse: kept here so the audio thread never frees it.
    pub(crate) payload: Option<Payload>,
    /// The payload of a panic that came after the fuse blew, kept for the same reason.
    pub(crate) later_payload: Option<Payload>,
    /// Whether the last call reported idle.
    pub(crate) idle: bool,
    /// The output frame after the last one of the node's call in the block before, or `None` when
    /// it had none: before its first call and after a skip.
    pub(crate) next_frame: Option<Frame>,
    /// The rest values: a slot for each channel of the audio outputs and in-place ports, which the
    /// last call wrote, and after them as many again for the call a debug build makes to check a
    /// report, which changes none of the first.
    pub(crate) rest: Box<[F]>,
    /// Whether a debug build checks the node before it first skips it: that call left sound in an
    /// audio output, or the node has an event output or in-place event port. Always `false` in a
    /// release build.
    pub(crate) unchecked: bool,
    pub(crate) writers: NodeMetricsWriters,
}

impl<F: Float> core::fmt::Debug for NodeState<F> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("NodeState")
            .field("fused", &self.payload.is_some())
            .field("idle", &self.idle)
            .finish_non_exhaustive()
    }
}

/// A shared [`NodeState`], which the graph and every instance that runs the node share.
///
/// Only one thread at a time uses it, since a plan runs each node once per block. If two ever do,
/// it panics.
pub type NodeHandle<F> = Arc<ExclusiveCell<NodeState<F>>>;

impl<F: Float> NodeState<F> {
    /// Creates the state of a node that runs `processor`, and the metrics that read it.
    ///
    /// `declaration` is the one that `prepare` returned beside the processor. This allocates, so
    /// call it on an ordinary thread.
    ///
    /// # Examples
    ///
    /// See the [crate's quick start](crate#quick-start) for an example.
    #[must_use]
    pub fn new(processor: Box<dyn Processor<F>>, declaration: &Declaration) -> (Self, NodeMetrics) {
        let outputs = declaration.audio_outputs().iter().map(|(_, map)| map);
        let in_place = declaration.audio_in_places().iter().map(|(_, map)| map);
        let channels = outputs.map(|map| map.channels().count()).sum::<usize>()
            + in_place.map(|map| map.channels().count()).sum::<usize>();
        let (last_call_time_writer, last_call_time) = gauge(Seconds::new(0.0));
        let (panicked_writer, panicked) = gauge(false);
        let (refused_writer, refused_events) = counter::<u64>();
        let (breach_writer, idle_breaches) = counter::<u64>();
        let state = Self {
            processor,
            fuse: Fuse::new(),
            payload: None,
            later_payload: None,
            idle: false,
            next_frame: None,
            rest: vec![F::SILENCE; 2 * channels].into_boxed_slice(),
            unchecked: false,
            writers: NodeMetricsWriters {
                last_call_time: last_call_time_writer,
                panicked: panicked_writer,
                refused_events: refused_writer,
                idle_breaches: breach_writer,
            },
        };
        let metrics = NodeMetrics {
            last_call_time,
            panicked,
            refused_events,
            idle_breaches,
        };
        (state, metrics)
    }

    /// The rest values the node's last call named.
    pub(crate) fn rest_values(&self) -> &[F] {
        self.rest.get(..self.rest.len() / 2).unwrap_or_default()
    }

    /// Puts the state in a shared handle, which [`Instance::new`](crate::Instance::new) takes.
    ///
    /// # Examples
    ///
    /// See the [crate's quick start](crate#quick-start) for an example.
    #[must_use]
    pub fn into_handle(self) -> NodeHandle<F> {
        Arc::new(ExclusiveCell::new(self))
    }
}

/// The writing ends of a node's metrics: they move with the node's state.
pub(crate) struct NodeMetricsWriters {
    pub(crate) last_call_time: GaugeWriter<Seconds>,
    pub(crate) panicked: GaugeWriter<bool>,
    pub(crate) refused_events: CounterWriter<u64>,
    pub(crate) idle_breaches: CounterWriter<u64>,
}

/// Readings of one node, written by the audio thread.
///
/// Every clone reads the same values.
#[derive(Clone, Debug)]
pub struct NodeMetrics {
    last_call_time: Gauge<Seconds>,
    panicked: Gauge<bool>,
    refused_events: Counter<u64>,
    idle_breaches: Counter<u64>,
}

impl NodeMetrics {
    /// Returns how long the node's last call took.
    #[must_use]
    pub fn last_call_time(&self) -> Seconds {
        self.last_call_time.get()
    }

    /// Returns `true` if the node panicked.
    ///
    /// A node that panics is not called again, and its outputs are silent from that block on. The
    /// panic is logged, so it reaches the [`LogDrain`](crate::LogDrain).
    #[must_use]
    pub fn has_panicked(&self) -> bool {
        self.panicked.get()
    }

    /// Returns how many events the node sent past the rate of an output, which were refused.
    ///
    /// The count only grows.
    #[must_use]
    pub fn refused_events(&self) -> u64 {
        self.refused_events.get()
    }

    /// Returns how many times the node said it was idle and then turned out not to be.
    ///
    /// A node that reports idle must give silence and no events while its inputs are silent. Debug
    /// builds check this once before the first skip, by calling the node one extra time. The events
    /// of that call are discarded. A node that writes sound or gives an event then is counted here
    /// and logged as an error. Its outputs stay silent all the same.
    ///
    /// Release builds check nothing, and the count stays zero.
    #[must_use]
    pub fn idle_breaches(&self) -> u64 {
        self.idle_breaches.get()
    }
}
