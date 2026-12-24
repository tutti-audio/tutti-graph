//! [`NodeState`], what a node keeps across blocks and instances, and [`NodeMetrics`], what the
//! control side reads of it.

use std::sync::Arc;
use tutti_buffers::Float;
use tutti_graph_node::{Declaration, Processor};
use tutti_graph_pool::ExclusiveCell;
use tutti_rt_metrics::{Counter, CounterWriter, Gauge, GaugeWriter, counter, gauge};
use tutti_rt_panic::{Fuse, Payload};
use tutti_units::{Frame, Seconds};

/// The state of one node: its processor, the fuse that stops it after a panic, and the writers of
/// its metrics.
///
/// It outlives every instance that runs the node: the graph keeps it in a [`NodeHandle`] for the
/// life of the node, and each instance that lists the node holds a clone of the handle.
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

/// A node's state, shared by the graph and every instance that lists the node. One participant at
/// a time uses it: the plan runs a node once per block, and the cell panics by name if two
/// participants ever meet in it.
pub type NodeHandle<F> = Arc<ExclusiveCell<NodeState<F>>>;

impl<F: Float> NodeState<F> {
    /// The state of a node that runs `processor`, the one `prepare` returned beside `declaration`,
    /// and the metrics of it.
    ///
    /// It allocates the cells of the metrics and the slots of the node's
    /// [rest values](tutti_graph_node::Io::rest_audio), on the control side.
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

    /// The state in a handle, which the graph keeps for the life of the node.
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

/// What the control side reads of a node, written by the audio thread. Each `Clone` reads the same
/// cells.
#[derive(Clone, Debug)]
pub struct NodeMetrics {
    last_call_time: Gauge<Seconds>,
    panicked: Gauge<bool>,
    refused_events: Counter<u64>,
    idle_breaches: Counter<u64>,
}

impl NodeMetrics {
    /// How long the node's last call took.
    #[must_use]
    pub fn last_call_time(&self) -> Seconds {
        self.last_call_time.get()
    }

    /// Whether the node panicked. A node that panics is not called again: its outputs are silent
    /// from that block on.
    #[must_use]
    pub fn has_panicked(&self) -> bool {
        self.panicked.get()
    }

    /// The events the node pushed past the rate of an event port and that the push refused, since
    /// the node was made: cumulative, never reset on read.
    #[must_use]
    pub fn refused_events(&self) -> u64 {
        self.refused_events.get()
    }

    /// The times a debug build found that the node reported idle and then wrote sound or gave an
    /// event, on silent inputs, no input event and no wake, since the node was made: cumulative,
    /// never reset on read. One call that does both is counted once. Its outputs read silence and
    /// hold no event all the same, and each time is logged as an error. A release build checks
    /// nothing and leaves it at zero.
    #[must_use]
    pub fn idle_breaches(&self) -> u64 {
        self.idle_breaches.get()
    }
}
