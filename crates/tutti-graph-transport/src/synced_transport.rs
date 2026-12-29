//! The transport as a node reads it, and where a node is in a song.

use crate::transport_source::{TransportOrigin, TransportSource};
use core::ops::Range;
use tutti_graph_controls::PublishedValueReader;
use tutti_graph_node::PrepareContext;
use tutti_rt_metrics::{SharedCounter, SharedCounterWriter, shared_counter};
use tutti_rt_seqlock::{Attempt, SeqLockReader};
use tutti_timeline::{GridPosition, HostSnapshot, HostTransport, Playback, Transport};
use tutti_units::{BeatDuration, Frame, Hz, Losses, SampleRate, Samples};

/// What your program can read back from a node that follows a transport. Clones share the counts.
#[derive(Clone, Debug)]
pub struct TransportReadings {
    /// What the node did not follow since it was built.
    ///
    /// A change that arrived too late is counted as *lost*, and a transport at the wrong sample
    /// rate as *refused*. See [`SyncedTransport`].
    pub transport_losses: SharedCounter<Losses>,
}

impl TransportReadings {
    /// Creates the counts of a new node, and the writer the node counts with.
    ///
    /// Give the writer to [`SyncedTransport::new`] or [`Song::new`](crate::tempo_sync::Song::new),
    /// and the readings to your program.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_transport::TransportReadings;
    /// use tutti_units::Losses;
    ///
    /// let (counter, readings) = TransportReadings::new();
    /// counter.add(Losses::refused(1));
    /// assert_eq!(readings.transport_losses.get(), Losses::refused(1));
    /// ```
    #[must_use]
    pub fn new() -> (SharedCounterWriter<Losses>, Self) {
        let (writer, transport_losses) = shared_counter();
        (writer, Self { transport_losses })
    }
}

/// The transport counts frames at another sample rate than the graph plays at.
///
/// `prepare` of a node that follows a transport fails with this.
#[derive(Clone, Copy, Debug, PartialEq, thiserror::Error)]
#[error(
    "the transport counts frames at {} Hz and the graph renders at {} Hz",
    transport.get(),
    graph.get()
)]
pub struct TransportRateError {
    /// The sample rate of the transport.
    pub transport: SampleRate,
    /// The sample rate of the graph.
    pub graph: SampleRate,
}

/// The transport of a song as a node reads it: playing or stopped, at what beat and tempo.
///
/// A *transport* is the play head of a song. A node that follows one, such as a tempo-synced echo,
/// keeps this and reads it for each block. It takes the transport in force on each frame with
/// [`Transport::at`], or [`Transport::spans`] over a block, so that all nodes change on the same
/// frame.
///
/// # When your program changes the transport
///
/// A node may be asked for frames ahead of what is heard, to make up for latency. So a command
/// takes effect no earlier than the first frame no node has computed yet: the frames rendered,
/// plus the graph's output latency. A [`TransportPublisher`](crate::TransportPublisher) adds the
/// latency for you.
///
/// # What is counted
///
/// The `losses` count given to [`new`](Self::new) records two things:
///
/// - **Lost:** a change that arrived after the node had computed its frame. The node takes it from
///   its next frame, and a beat before that frame, such as the downbeat of a Play, is not given.
///   With a tempo from outside, known only as it comes, every change is lost. A transport made by
///   hand, not by a `Machine`, counts none.
/// - **Refused:** a transport published at another sample rate than the graph's. Its positions
///   would be wrong: at 44.1 kHz in a 48 kHz graph the song runs about 9 % fast.
///   [`read`](Self::read) gives `None` until a transport at the right rate arrives. A transport
///   replaced before the node read it is not counted.
///
/// # Examples
///
/// A transport at the wrong rate is refused and counted:
///
/// ```
/// use arc_lend::{Collector, Publisher};
/// use tutti_graph_node::{PrepareContext, RenderConfig};
/// use tutti_music::MeterMap;
/// use tutti_graph_transport::SyncedTransport;
/// use tutti_rt_metrics::shared_counter;
/// use tutti_tempo::TempoMap;
/// use tutti_timeline::Transport;
/// use tutti_units::{Bpm, Frame, Losses, SampleRate, Samples};
///
/// let at = |rate| {
///     let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
///     Transport::new(tempo, MeterMap::default(), rate, Samples::new(512))
/// };
/// let publisher = Publisher::new(at(SampleRate::HZ_48000));
/// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
/// # let mut cx = PrepareContext::new(&config, &mut collector);
/// let (counter, losses) = shared_counter();
/// let mut synced = SyncedTransport::new(&publisher, counter, &mut cx)?;
/// let block = Frame::ZERO..Frame::new(512);
/// assert!(synced.read(block.clone(), |transport| transport.is_some()));
///
/// publisher.publish(at(SampleRate::HZ_44100));
/// assert!(synced.read(block, |transport| transport.is_none()));
/// assert_eq!(losses.get(), Losses::refused(1));
/// # Ok::<(), tutti_graph_transport::TransportRateError>(())
/// ```
#[derive(Debug)]
pub struct SyncedTransport {
    reader: TransportReader,
    /// The graph's.
    rate: SampleRate,
    losses: SharedCounterWriter<Losses>,
    /// The end of the block read last, or 0 when none was followed: the frames before it are
    /// rendered.
    rendered_end: Frame,
    /// The changes that come before it.
    rendered_change_count: u64,
    /// Whether nothing has been read yet, so that the first read is new.
    is_first_read: bool,
}

/// The transport of a [`TransportSource`] as one processor reads it, and what it read last.
#[derive(Debug)]
enum TransportReader {
    Published(PublishedValueReader<Transport>),
    Host {
        snapshots: SeqLockReader<HostSnapshot>,
        /// The write of the snapshot `host` was restored from.
        last_snapshot_seq: u64,
        /// This reader's own, so that nothing changes it while the node reads.
        restored_transport: Box<HostTransport>,
    },
}

impl TransportReader {
    /// Calls `with` with the transport in force, and whether it is another one than in the last
    /// call.
    fn read<R>(&mut self, first: Frame, with: impl FnOnce(&Transport, bool) -> R) -> R {
        match self {
            Self::Published(published) => published.read_new(first, with),
            Self::Host {
                snapshots,
                last_snapshot_seq,
                restored_transport,
            } => {
                // The host's transport is written before the graph renders, so no write overlaps the
                // copy. One that did would leave this one in force until the next call.
                let is_new_value = match snapshots.read_once() {
                    Attempt::Stable(seq, snapshot) if seq != *last_snapshot_seq => {
                        restored_transport.restore(&snapshot);
                        *last_snapshot_seq = seq;
                        true
                    }
                    _ => false,
                };
                with(restored_transport.transport(), is_new_value)
            }
        }
    }

    /// Calls `with` with the transport read last, or with `None` when there is another one since.
    fn with_unchanged_transport<R>(&mut self, with: impl FnOnce(Option<&Transport>) -> R) -> R {
        match self {
            Self::Published(published) => published.last_read(with),
            Self::Host {
                snapshots,
                last_snapshot_seq,
                restored_transport,
            } => {
                let is_same = matches!(snapshots.read_once(), Attempt::Stable(seq, _) if seq == *last_snapshot_seq);
                with(is_same.then_some(restored_transport.transport()))
            }
        }
    }
}

impl SyncedTransport {
    /// Reads `transport` for a node of the graph `cx` prepares, counting in `losses`.
    ///
    /// Call it from `prepare`.
    ///
    /// # Errors
    ///
    /// Returns [`TransportRateError`] if the transport now counts frames at another sample rate
    /// than the graph's.
    ///
    /// See [`SyncedTransport`] for an example.
    pub fn new(
        transport: impl Into<TransportSource>,
        losses: SharedCounterWriter<Losses>,
        cx: &mut PrepareContext<'_>,
    ) -> Result<Self, TransportRateError> {
        let rate = cx.config().sample_rate();
        let mut reading = match transport.into().0 {
            TransportOrigin::Published {
                publisher,
                notifiers,
                ..
            } => {
                // The node's background work is asked again after each change of the song.
                notifiers.add(cx.notifier());
                TransportReader::Published(PublishedValueReader::new(&publisher, cx))
            }
            TransportOrigin::Host(host) => {
                let reading = TransportReader::Host {
                    snapshots: host.snapshots.clone(),
                    last_snapshot_seq: 0,
                    restored_transport: Box::new(HostTransport::new(host.rate, host.max_block)),
                };
                TransportSource(TransportOrigin::Host(host)).add_change_notifier(cx.notifier());
                reading
            }
        };
        let transport = reading.read(Frame::ZERO, |transport, _| transport.sample_rate());
        if transport != rate {
            return Err(TransportRateError {
                transport,
                graph: rate,
            });
        }
        Ok(Self {
            reader: reading,
            rate,
            losses,
            rendered_end: Frame::ZERO,
            rendered_change_count: 0,
            is_first_read: true,
        })
    }

    /// Calls `with` with the transport to compute the frames of `block` by.
    ///
    /// It is the newest one your program or the host gave. `with` gets `None` if that one has the
    /// wrong sample rate. The transport on one frame of `block` is [`Transport::at`] of it.
    ///
    /// An empty `block` computes nothing: a node reads its starting values in `prepare` that way.
    ///
    /// See [`SyncedTransport`] for an example.
    pub fn read<R>(
        &mut self,
        block: Range<Frame>,
        with: impl FnOnce(Option<&Transport>) -> R,
    ) -> R {
        self.read_new(block, |transport, _| with(transport))
    }

    /// Does what [`read`](Self::read) does, and also tells `with` whether the transport is new.
    ///
    /// `is_new` is `true` when the transport is not the one of the last `read` or `read_new`, and
    /// on the first of these calls. A processor that keeps something worked out from the
    /// transport, such as what a clip reads next, works it out again then. There is no call that
    /// asks without reading: a transport given between the question and the read would be missed.
    ///
    /// - [`wakes`](Self::wakes) reads nothing: the next `read_new` still says it is new.
    /// - A transport with the wrong sample rate is new once, with `None`.
    /// - A host's transport is new when the host jumped or changed, and not while it plays on.
    ///   One that was being written during the call is left for the next, which says it is new.
    /// - A read of an empty block counts as any other.
    ///
    /// # Examples
    ///
    /// ```
    /// use arc_lend::Collector;
    /// use tutti_graph_node::{PrepareContext, RenderConfig};
    /// # use tutti_music::MeterMap;
    /// # use tutti_tempo::TempoMap;
    /// # use tutti_timeline::Transport;
    /// # use tutti_units::{Bpm, SampleRate, Samples};
    /// use tutti_graph_transport::{SyncedTransport, TransportPublisher};
    /// use tutti_rt_metrics::shared_counter;
    /// use tutti_timeline::{At, Command};
    /// use tutti_units::Frame;
    ///
    /// # let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
    /// # let block = Samples::new(512);
    /// # let start = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, block);
    /// let mut transport = TransportPublisher::new(start);
    /// # let (config, mut collector) = (RenderConfig::default(), Collector::new());
    /// # let mut cx = PrepareContext::new(&config, &mut collector);
    /// let (counter, _) = shared_counter();
    /// let mut synced = SyncedTransport::new(&transport, counter, &mut cx)?;
    /// let mut is_new = |first: u64| {
    ///     let block = Frame::new(first)..Frame::new(first + 512);
    ///     synced.read_new(block, |_, is_new| is_new)
    /// };
    /// assert!(is_new(0));
    /// assert!(!is_new(512));
    /// transport.command(Command::Play { at: At::NextBlock }, Frame::new(1_024))?;
    /// assert!(is_new(1_024));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn read_new<R>(
        &mut self,
        block: Range<Frame>,
        with: impl FnOnce(Option<&Transport>, bool) -> R,
    ) -> R {
        let Self {
            reader,
            rate,
            losses,
            rendered_end,
            rendered_change_count,
            is_first_read,
        } = self;
        reader.read(block.start, |transport, is_new_value| {
            // Taken also when the value is new, so that one value is not new twice.
            let was_first_read = std::mem::take(is_first_read);
            let is_new = is_new_value || was_first_read;
            if transport.sample_rate() != *rate {
                if is_new_value {
                    losses.add(Losses::refused(1));
                }
                *rendered_end = Frame::ZERO;
                return with(None, is_new);
            }
            if is_new_value && *rendered_end > Frame::ZERO {
                let late = transport.changes_before(*rendered_end);
                losses.add(Losses::lost(late.saturating_sub(*rendered_change_count)));
            }
            if block.start < block.end {
                *rendered_end = block.end;
            }
            *rendered_change_count = transport.changes_before(*rendered_end);
            with(Some(transport), is_new)
        })
    }

    /// Returns whether a sleeping node must be called for the block of `frames` frames at `first`.
    ///
    /// It must when a new transport arrived since the last [`read`](Self::read), or a queued change
    /// comes before the block ends. Return this from the processor's `wakes`.
    ///
    /// ```
    /// use tutti_graph_transport::SyncedTransport;
    /// use tutti_units::{Frame, Samples};
    ///
    /// fn wakes(transport: &mut SyncedTransport, first: Frame, frames: Samples) -> bool {
    ///     transport.wakes(first, frames)
    /// }
    /// ```
    pub fn wakes(&mut self, first: Frame, frames: Samples) -> bool {
        let Self {
            reader,
            rate,
            rendered_end,
            rendered_change_count,
            ..
        } = self;
        reader.with_unchanged_transport(|transport| {
            let Some(transport) = transport else {
                return true;
            };
            if transport.sample_rate() != *rate {
                return false;
            }
            let end = first + frames;
            if transport.changes_before(end) != *rendered_change_count {
                return true;
            }
            *rendered_end = end;
            false
        })
    }
}

/// Returns where `frame` falls on a grid of lines `grid` beats apart, such as every beat.
///
/// The result is the number of the last line and how far past it the frame is, from 0 to 1. While
/// the transport plays, the fraction is exactly 0 on the frame a line falls on. While it is
/// stopped, the place is that of the beat it stands on, on every frame. It is
/// [`Transport::grid_position_at`] in the first case.
///
/// Returns `None` if `grid` is not finite and above zero.
///
/// # Examples
///
/// Stopped on beat 2.25, with a line every beat:
///
/// ```
/// use tutti_music::MeterMap;
/// use tutti_graph_transport::transport_grid_position;
/// use tutti_tempo::TempoMap;
/// use tutti_timeline::{Playback, Transport};
/// use tutti_units::{Beat, BeatDuration, Bpm, Frame, SampleRate, Samples};
///
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let stopped = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512))
///     .with_playback(Playback::Stopped { beat: Beat::new(2.25) })
///     .unwrap();
///
/// let at = transport_grid_position(&stopped, BeatDuration::new(1.0), Frame::new(48_000)).unwrap();
/// assert_eq!((at.index, at.fraction), (2, 0.25));
/// assert!(transport_grid_position(&stopped, BeatDuration::new(0.0), Frame::ZERO).is_none());
/// ```
#[must_use]
pub fn transport_grid_position(
    transport: &Transport,
    grid: BeatDuration,
    frame: Frame,
) -> Option<GridPosition> {
    match transport.playback() {
        Playback::Playing { .. } => transport.grid_position_at(grid, frame),
        Playback::Stopped { .. } => {
            transport.grid_position_of(grid, transport.position_at(frame).beat)
        }
    }
}

/// Returns how many cycles of `length` beats have passed at `frame`, and how fast they pass there.
///
/// This is what a tempo-synced wave needs: its position and its speed. The count is
/// [`transport_grid_position`] as one number, so it is whole on a line's frame. The speed is in
/// cycles per second, and 0 while the transport is stopped.
///
/// A `length` that is not finite and above zero gives `(0.0, Hz::ZERO)`.
///
/// # Examples
///
/// At 120 beats per minute, a one-beat cycle passes twice a second:
///
/// ```
/// use tutti_music::MeterMap;
/// use tutti_graph_transport::transport_grid_cycles;
/// use tutti_tempo::TempoMap;
/// use tutti_timeline::{Playback, Transport};
/// use tutti_units::{Beat, BeatDuration, Bpm, Frame, Hz, SampleRate, Samples};
///
/// let tempo = TempoMap::constant(Bpm::new(120.0).unwrap());
/// let playing = Transport::new(tempo, MeterMap::default(), SampleRate::HZ_48000, Samples::new(512))
///     .with_playback(Playback::Playing { since: Frame::ZERO, from: Beat::ZERO })
///     .unwrap();
///
/// // Frame 36 000 is three quarters of a second in: a beat and a half.
/// let (cycles, speed) = transport_grid_cycles(&playing, BeatDuration::new(1.0), Frame::new(36_000));
/// assert_eq!((cycles, speed), (1.5, Hz::new(2.0)));
/// ```
#[must_use]
pub fn transport_grid_cycles(
    transport: &Transport,
    length: BeatDuration,
    frame: Frame,
) -> (f64, Hz) {
    let Some(at) = transport_grid_position(transport, length, frame) else {
        return (0.0, Hz::ZERO);
    };
    let rate = match transport.playback() {
        Playback::Playing { .. } => {
            Hz::new(transport.position_at(frame).tempo.get() / 60.0 / length.get())
        }
        Playback::Stopped { .. } => Hz::ZERO,
    };
    (at.index as f64 + at.fraction, rate)
}
