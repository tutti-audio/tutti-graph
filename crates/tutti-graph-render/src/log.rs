//! [`LogDrain`], which reads the records that nodes log.

use std::sync::Arc;
use tutti_rt_log::{LevelFilter, Lost, MaxLevel, Receiver, Record};

/// Reads the records that nodes have logged.
///
/// A node logs with the macros of `tutti-rt-log`. The audio thread puts each record in a buffer,
/// one per thread of the pool, stamped with the node's key and the block's first frame. Nothing is
/// printed: what becomes of a record is up to you.
///
/// Read the records often enough that the buffers never fill, for example once per screen frame. A
/// record with no room is counted ([`lost`](Self::lost)) and dropped.
///
/// It is `Send` and `Sync`.
#[derive(Debug)]
#[must_use = "records nobody reads are lost once their ring is full"]
pub struct LogDrain {
    /// Each ring's reader.
    receivers: Box<[Receiver]>,
    max_level: Arc<MaxLevel>,
}

impl LogDrain {
    pub(crate) fn new(receivers: Vec<Receiver>, max_level: Arc<MaxLevel>) -> Self {
        Self {
            receivers: receivers.into_boxed_slice(),
            max_level,
        }
    }

    /// Returns an iterator that takes the waiting records out.
    ///
    /// It ends when the buffers are empty. A record it has not yet yielded stays for a later call.
    ///
    /// Records of one thread come in the order it logged them. Records of two threads come one
    /// thread after the other, so they are not in order of time.
    pub fn try_iter(&self) -> impl Iterator<Item = Record> + '_ {
        self.receivers.iter().flat_map(Receiver::try_iter)
    }

    /// Sets the most detailed level that nodes log at. The audio thread reads it at its next block.
    ///
    /// The level is [`WARN`](LevelFilter::WARN) until you set it. A record above the level is never
    /// made.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::RenderConfig;
    /// use tutti_graph_pool::ThreadPoolBuilder;
    /// use tutti_graph_render::Renderer;
    /// use tutti_rt_log::LevelFilter;
    ///
    /// let pool = ThreadPoolBuilder::new().build()?;
    /// let (_renderer, _control, log) = Renderer::<f32>::new(pool, RenderConfig::default(), 64);
    /// log.set_max_level(LevelFilter::INFO);
    /// assert_eq!(log.try_iter().count(), 0); // No node has run.
    /// assert_eq!(log.lost().ring_full, 0);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn set_max_level(&self, level: LevelFilter) {
        self.max_level.set(level);
    }

    /// Returns how many records were lost so far, over all threads.
    ///
    /// The count only grows, and reading does not reset it.
    #[must_use]
    pub fn lost(&self) -> Lost {
        self.receivers.iter().map(Receiver::lost).sum()
    }
}
