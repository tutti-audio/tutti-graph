//! [`LogDrain`], the control side's end of the records nodes log.

use std::sync::Arc;
use tutti_graph_pool::ExclusiveCell;
use tutti_rt_log::{LevelFilter, Lost, MaxLevel, Receiver, Record};

/// The records the renderer's nodes logged, waiting to be read on a control thread.
///
/// A node logs with `tutti-rt-log`'s macros; the audio thread holds its records in a ring per
/// participant of the pool. [`try_iter`](Self::try_iter) takes the waiting records out of the
/// rings as values. The library logs nothing itself: what becomes of a record (a logger, a console
/// in an interface) is the app's choice.
///
/// Nothing empties the rings on its own: an app reads them on a timer of its own, its frame or a
/// thread it owns, often enough that a ring never fills. A record a full ring refuses is counted
/// ([`lost`](Self::lost)), never waited for.
///
/// The audio thread logs at [`WARN`](LevelFilter::WARN) until
/// [`set_max_level`](Self::set_max_level) sets another level; a record above the level is never
/// made.
///
/// It is `Send` and `Sync`, so it can live on another thread than the graph, or be shared with
/// another.
#[derive(Debug)]
#[must_use = "records nobody reads are lost once their ring is full"]
pub struct LogDrain {
    /// Each ring's reader, in a cell that makes the drain `Sync`: only `&mut self` reaches it.
    receivers: Box<[ExclusiveCell<Receiver>]>,
    max_level: Arc<MaxLevel>,
}

impl LogDrain {
    pub(crate) fn new(receivers: Vec<Receiver>, max_level: Arc<MaxLevel>) -> Self {
        Self {
            receivers: receivers.into_iter().map(ExclusiveCell::new).collect(),
            max_level,
        }
    }

    /// An iterator that takes the waiting records, oldest first. It ends when the rings are empty;
    /// a record it has not yielded stays for a later one.
    ///
    /// Records of one participant come in the order it logged them; records of two participants
    /// come one participant after the other, so their order is the order of their times only
    /// within a participant.
    pub fn try_iter(&mut self) -> impl Iterator<Item = Record> + '_ {
        self.receivers
            .iter_mut()
            .flat_map(|receiver| receiver.get_mut().try_iter())
    }

    /// Sets the most verbose level the audio thread logs at. It reads the level at its next block.
    pub fn set_max_level(&mut self, level: LevelFilter) {
        self.max_level.set(level);
    }

    /// The records lost so far, summed over the participants: cumulative, never reset on read.
    #[must_use]
    pub fn lost(&mut self) -> Lost {
        self.receivers
            .iter_mut()
            .map(|receiver| receiver.get_mut().lost())
            .fold(Lost::default(), |sum, lost| Lost {
                batch_full: sum.batch_full.saturating_add(lost.batch_full),
                ring_full: sum.ring_full.saturating_add(lost.ring_full),
            })
    }
}
