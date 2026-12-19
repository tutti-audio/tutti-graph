//! [`LogDrain`], the control side's end of the records nodes log.

use std::sync::Arc;
use tutti_graph_pool::ExclusiveCell;
use tutti_rt_log::{LevelFilter, Lost, MaxLevel, Receiver, Record};

/// The records the renderer's nodes logged, waiting to be emitted on a control thread.
///
/// A node logs with `tutti-rt-log`'s macros; the audio thread holds its records in a ring per
/// participant of the pool, and never calls a subscriber. [`drain`](Self::drain) moves every
/// waiting record out of the rings and emits it through `tracing`, as the event the node's own
/// macro call would have sent: at the record's level, target, file and line, with its values as
/// fields. So the app's subscriber, filters and layers see it as any other event, and a filter
/// such as `my_synth=debug` reaches it.
///
/// Nothing drains the rings on its own: an app calls `drain` on a timer of its own, its frame or
/// a thread it owns, often enough that a ring never fills. A record a full ring refuses is
/// counted ([`lost`](Self::lost)), never waited for.
///
/// The level the audio thread logs at follows `tracing`: each drain sets it to
/// [`LevelFilter::current`], the most verbose level a subscriber wants, so a node never makes a
/// record every subscriber would discard. [`set_max_level`](Self::set_max_level) fixes it instead.
///
/// It is `Send` and `Sync`, so it can live on another thread than the graph, or be shared with
/// another.
#[derive(Debug)]
#[must_use = "a drain nobody drains drops what nodes log once its ring is full"]
pub struct LogDrain {
    /// Each ring's reader, in a cell that makes the drain `Sync`: only `&mut self` reaches it.
    receivers: Box<[ExclusiveCell<Receiver>]>,
    max_level: Arc<MaxLevel>,
    fixed: Option<LevelFilter>,
}

impl LogDrain {
    pub(crate) fn new(receivers: Vec<Receiver>, max_level: Arc<MaxLevel>) -> Self {
        Self {
            receivers: receivers.into_iter().map(ExclusiveCell::new).collect(),
            max_level,
            fixed: None,
        }
    }

    /// Emits every waiting record through `tracing`, and returns how many it emitted.
    ///
    /// Records of one participant come in the order it logged them; records of two participants
    /// come one participant after the other, so their order is the order of their times only
    /// within a participant.
    pub fn drain(&mut self) -> usize {
        self.drain_with(tutti_rt_log::emit)
    }

    /// Hands every waiting record to `each` in place of `tracing`, and returns how many it handed.
    ///
    /// For an app that shows the records itself, as a console in its interface.
    pub fn drain_with(&mut self, mut each: impl FnMut(&Record)) -> usize {
        self.max_level
            .set(self.fixed.unwrap_or_else(LevelFilter::current));
        let mut count = 0;
        for receiver in &mut self.receivers {
            for record in receiver.get_mut().try_iter() {
                each(&record);
                count += 1;
            }
        }
        count
    }

    /// Fixes the level the audio thread logs at to `level`, or, with `None`, has it follow
    /// [`LevelFilter::current`] again. The audio thread reads it at its next block.
    pub fn set_max_level(&mut self, level: Option<LevelFilter>) {
        self.fixed = level;
        self.max_level
            .set(level.unwrap_or_else(LevelFilter::current));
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
