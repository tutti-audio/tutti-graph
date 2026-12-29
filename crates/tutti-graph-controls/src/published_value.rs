//! A processor's reader of a value that your program publishes.

use arc_lend::{Publisher, Reader};
use tutti_graph_node::{PrepareContext, RunningWriter};
use tutti_rt_seqlock::Generation;
use tutti_units::Frame;

/// A processor's side of a value your program changes, one too big for a knob, such as a table.
///
/// The processor reads the newest value here without locking. The graph frees the old values
/// later, off the audio thread.
///
/// For a value your program sets, get one from [`Setting::reader`](crate::Setting::reader): the
/// setting then tells your program what was taken and from which frame. [`new`](Self::new) reads a
/// plain [`Publisher`], which tells nothing back.
///
/// # Examples
///
/// ```
/// use arc_lend::{Collector, Publisher};
/// use tutti_graph_node::{PrepareContext, RenderConfig};
/// use tutti_graph_controls::PublishedValueReader;
/// use tutti_units::Frame;
///
/// let publisher = Publisher::new(vec![1.0f32, 0.5]);
/// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
/// # let mut cx = PrepareContext::new(&config, &mut collector);
/// // In `prepare`.
/// let mut table = PublishedValueReader::new(&publisher, &mut cx);
/// assert!(!table.has_new_value());
///
/// publisher.publish(vec![0.25]);
/// assert!(table.has_new_value()); // what the processor's `wakes` returns
/// // In `process`, with the block's first frame of the node's output.
/// assert_eq!(table.read(Frame::new(512), |values| values[0]), 0.25);
/// assert!(!table.has_new_value());
/// ```
pub struct PublishedValueReader<T> {
    reader: Reader<T>,
    last_read_seq: u64,
    /// Where to record what is read, for the reader of a setting.
    running_record: Option<RunningWriter>,
}

impl<T> core::fmt::Debug for PublishedValueReader<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PublishedValueReader")
            .field("seen", &self.last_read_seq)
            .finish_non_exhaustive()
    }
}

impl<T: Send + Sync + 'static> PublishedValueReader<T> {
    /// Creates a reader of `publisher`. The value published now counts as already read.
    ///
    /// It may allocate, so call it from `prepare`.
    ///
    /// See [`PublishedValueReader`] for an example.
    #[must_use]
    pub fn new(publisher: &Publisher<T>, cx: &mut PrepareContext<'_>) -> Self {
        let mut reader = cx.reader(publisher);
        let last_read_seq = reader.lend().seq();
        Self {
            reader,
            last_read_seq,
            running_record: None,
        }
    }

    /// A reader of `publisher` that records in `running` what it reads.
    pub(crate) fn with_running_record(
        publisher: &Publisher<T>,
        cx: &mut PrepareContext<'_>,
        running: RunningWriter,
    ) -> Self {
        Self {
            running_record: Some(running),
            ..Self::new(publisher, cx)
        }
    }

    /// Calls `with` with the value published last, and returns its result.
    ///
    /// `first` is the block's first frame of the node's output, such as `Io::output_frame`. A
    /// [`Setting`](crate::Setting) says it is [running](crate::Setting::running) from there.
    ///
    /// See [`PublishedValueReader`] for an example.
    pub fn read<R>(&mut self, first: Frame, with: impl FnOnce(&T) -> R) -> R {
        self.read_new(first, |value, _| with(value))
    }

    /// Does what [`read`](Self::read) does, and also tells `with` whether the value is new.
    ///
    /// `is_new` is `true` when the value was published since the last `read` or `read_new`. Use
    /// this when a new value needs more work than reading it: a check with
    /// [`has_new_value`](Self::has_new_value) before `read` can miss a value published between the
    /// two.
    ///
    /// # Examples
    ///
    /// ```
    /// use arc_lend::{Collector, Publisher};
    /// # use tutti_graph_node::{PrepareContext, RenderConfig};
    /// use tutti_graph_controls::PublishedValueReader;
    /// use tutti_units::Frame;
    ///
    /// let publisher = Publisher::new(1);
    /// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// # let mut cx = PrepareContext::new(&config, &mut collector);
    /// let mut reader = PublishedValueReader::new(&publisher, &mut cx);
    /// publisher.publish(2);
    /// let mut read = |first| reader.read_new(first, |value, is_new| (*value, is_new));
    /// assert_eq!(read(Frame::ZERO), (2, true));
    /// assert_eq!(read(Frame::new(512)), (2, false));
    /// ```
    pub fn read_new<R>(&mut self, first: Frame, with: impl FnOnce(&T, bool) -> R) -> R {
        let loan = self.reader.lend();
        let seq = loan.seq();
        let is_new = seq != self.last_read_seq;
        self.last_read_seq = seq;
        let result = with(&loan, is_new);
        // After `with`: the value is taken once it has been used.
        if let Some(running) = &mut self.running_record {
            running.set(generation_of_seq(seq), first);
        }
        result
    }

    /// Calls `with` with the value taken by the last [`read`](Self::read) or
    /// [`read_new`](Self::read_new), or with `None` once another one has been published.
    ///
    /// Before the first read it is the value published when the reader was made. Nothing is taken,
    /// so [`has_new_value`](Self::has_new_value) answers as before.
    ///
    /// # Examples
    ///
    /// ```
    /// use arc_lend::{Collector, Publisher};
    /// # use tutti_graph_node::{PrepareContext, RenderConfig};
    /// use tutti_graph_controls::PublishedValueReader;
    /// use tutti_units::Frame;
    ///
    /// let publisher = Publisher::new(1);
    /// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// # let mut cx = PrepareContext::new(&config, &mut collector);
    /// let mut reader = PublishedValueReader::new(&publisher, &mut cx);
    /// assert_eq!(reader.last_read(|value| value.copied()), Some(1));
    ///
    /// publisher.publish(2);
    /// assert_eq!(reader.last_read(|value| value.copied()), None);
    /// assert!(reader.has_new_value());
    ///
    /// reader.read(Frame::ZERO, |_| ());
    /// assert_eq!(reader.last_read(|value| value.copied()), Some(2));
    /// ```
    pub fn last_read<R>(&mut self, with: impl FnOnce(Option<&T>) -> R) -> R {
        let loan = self.reader.lend();
        with((loan.seq() == self.last_read_seq).then_some(&*loan))
    }

    /// Calls `with` with the value published last, without taking it.
    ///
    /// For `prepare`, to work out what a processor starts from. No block has used the value, so
    /// [`Setting::running`](crate::Setting::running) does not move and
    /// [`has_new_value`](Self::has_new_value) answers as before.
    ///
    /// # Examples
    ///
    /// ```
    /// use arc_lend::Collector;
    /// # use tutti_graph_node::{PrepareContext, RenderConfig};
    /// use tutti_graph_controls::Setting;
    ///
    /// let setting = Setting::new(1);
    /// let number = setting.set(2);
    /// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// # let mut cx = PrepareContext::new(&config, &mut collector);
    /// let mut reader = setting.reader(&mut cx);
    /// assert_eq!(reader.peek(|value| *value), 2);
    /// assert!(!setting.running().generation.has_reached(number));
    /// ```
    pub fn peek<R>(&mut self, with: impl FnOnce(&T) -> R) -> R {
        with(&self.reader.lend())
    }

    /// Does what [`peek`](Self::peek) does, and also tells `with` the number of the value: the
    /// one [`Setting::set`](crate::Setting::set) returned for it.
    ///
    /// For background work that prepares something for each new value. Compare the number with
    /// the last one you saw: [`has_new_value`](Self::has_new_value) is about what was
    /// [read](Self::read), which peeking does not change.
    ///
    /// # Examples
    ///
    /// ```
    /// use arc_lend::Collector;
    /// # use tutti_graph_node::{PrepareContext, RenderConfig};
    /// use tutti_graph_controls::Setting;
    ///
    /// let setting = Setting::new(1);
    /// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// # let mut cx = PrepareContext::new(&config, &mut collector);
    /// let mut reader = setting.reader(&mut cx);
    /// let number = setting.set(2);
    /// let seen = reader.peek_with_generation(|value, generation| (*value, generation));
    /// assert_eq!(seen, (2, number));
    /// assert!(!setting.running().generation.has_reached(number));
    /// ```
    pub fn peek_with_generation<R>(&mut self, with: impl FnOnce(&T, Generation) -> R) -> R {
        let loan = self.reader.lend();
        with(&loan, generation_of_seq(loan.seq()))
    }

    /// Returns whether there is a value to [`read`](Self::read): one published since the last
    /// read, or for the reader of a [`Setting`](crate::Setting) one set before the processor was
    /// made and not read yet.
    ///
    /// Return this from the processor's `wakes`.
    ///
    /// See [`PublishedValueReader`] for an example.
    pub fn has_new_value(&mut self) -> bool {
        let seq = self.reader.lend().seq();
        seq != self.last_read_seq
            || self
                .running_record
                .as_ref()
                .is_some_and(|running| running.generation() != generation_of_seq(seq))
    }
}

/// The [`Generation`] of the publish numbered `seq`.
pub(crate) fn generation_of_seq(seq: u64) -> Generation {
    // A generation wraps, and is compared with `has_reached`.
    Generation::new(seq as u32)
}
