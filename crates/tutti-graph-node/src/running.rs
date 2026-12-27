//! [`Running`], which says what runs and since when, and the pair that tells it from the audio
//! thread.

use std::sync::{Arc, Weak};

use tutti_rt_seqlock::{Attempt, Generation, SeqLockReader, SeqLockWriter};
use tutti_units::Frame;

/// What runs on the audio thread: a ticket, and the first frame rendered with it.
///
/// `tutti-graph`'s `Graph::running` returns one for the running commit. A node's handle can return
/// one for its own settings, so that an app knows from which frame a change is heard.
///
/// # Examples
///
/// ```
/// use tutti_graph_node::Running;
/// use tutti_graph_node::tutti_rt_seqlock::Generation;
/// use tutti_units::Frame;
///
/// let running = Running {
///     generation: Generation::new(2),
///     since: Frame::new(480),
/// };
/// assert!(running.generation.has_reached(Generation::new(1)));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Running {
    /// The ticket of what runs.
    pub generation: Generation,
    /// The first frame rendered with it, counted as the renderer counts its frames.
    pub since: Frame,
}

/// Creates the two ends through which the audio thread tells what it runs: the renderer its
/// commits, and a node its own settings.
///
/// It allocates, so call it away from the audio thread.
///
/// # Examples
///
/// ```
/// use tutti_graph_node::running_gauge;
/// use tutti_graph_node::tutti_rt_seqlock::Generation;
/// use tutti_units::Frame;
///
/// let (mut writer, reader) = running_gauge();
/// assert_eq!(reader.get().generation, Generation::new(0));
///
/// // Each block, on the audio thread: what it used, and the block's first frame.
/// writer.set(Generation::new(3), Frame::new(128));
/// writer.set(Generation::new(3), Frame::new(192));
/// assert_eq!(reader.get().generation, Generation::new(3));
/// assert_eq!(reader.get().since, Frame::new(128));
///
/// // An older one changes nothing.
/// writer.set(Generation::new(2), Frame::new(256));
/// assert_eq!(reader.get().generation, Generation::new(3));
///
/// drop(writer);
/// assert!(reader.is_closed());
/// ```
#[must_use]
pub fn running_gauge() -> (RunningWriter, RunningReader) {
    let cell = SeqLockWriter::new();
    let writer_token = Arc::new(());
    let reader = RunningReader {
        cell: cell.reader(),
        writer_token: Arc::downgrade(&writer_token),
    };
    let writer = RunningWriter {
        cell,
        last_generation: None,
        _writer_token: writer_token,
    };
    (writer, reader)
}

/// The end of a [`running_gauge`] that the audio thread writes.
#[derive(Debug)]
pub struct RunningWriter {
    cell: SeqLockWriter<[u64; 2]>,
    /// `None` before the first, which is noted whatever its number.
    last_generation: Option<Generation>,
    _writer_token: Arc<()>,
}

impl RunningWriter {
    /// Notes that what `generation` numbers runs from `first_frame` on, unless it, or a later
    /// one, is noted already. So a node may call it in every block with what it used.
    ///
    /// The first call is noted whatever its number. From then on one is later if
    /// [`has_reached`](Generation::has_reached) says so, which also holds where the numbers wrap.
    ///
    /// It neither locks nor allocates. See [`running_gauge`] for an example.
    pub fn set(&mut self, generation: Generation, first_frame: Frame) {
        let is_later = |last_generation| {
            generation != last_generation && generation.has_reached(last_generation)
        };
        if self.last_generation.is_none_or(is_later) {
            self.last_generation = Some(generation);
            self.cell
                .write([u64::from(generation.get()), first_frame.get()]);
        }
    }

    /// Returns the generation noted last, or zero before the first.
    #[must_use]
    pub fn generation(&self) -> Generation {
        self.last_generation.unwrap_or(Generation::new(0))
    }
}

/// The end of a [`running_gauge`] that says what runs. Every clone reads the same.
#[derive(Clone, Debug)]
pub struct RunningReader {
    cell: SeqLockReader<[u64; 2]>,
    writer_token: Weak<()>,
}

impl RunningReader {
    /// Returns what was noted last, with the first frame it ran. Before the first
    /// [`set`](RunningWriter::set), both are zero.
    ///
    /// See [`running_gauge`] for an example.
    #[must_use]
    pub fn get(&self) -> Running {
        // A pair is written once a change, so a read that a write spoiled is soon made again.
        let [generation, since] = loop {
            if let Some(pair) = self.cell.read() {
                break pair;
            }
            // `read` also gives up when the writer was put off the processor in a write.
            if let Attempt::Unwritten = self.cell.read_once() {
                break [0, 0];
            }
        };
        Running {
            generation: Generation::new(u32::try_from(generation).unwrap_or_default()),
            since: Frame::new(since),
        }
    }

    /// Returns whether the writer is gone, so that nothing more will be noted.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.writer_token.strong_count() == 0
    }
}
