//! [`Io`], what a processor reads and writes in one call of
//! [`Processor::process`](crate::Processor::process).
//!
//! A node author uses [`Io`], [`AudioInputs`] and [`AudioOutputs`]. The other types are for code
//! that renders a graph.

use crate::AudioSource;
use crate::declaration::{MAX_PORTS_PER_KIND, PortKind, TooManyPorts};
use crate::port::{
    AudioInPlace, AudioInput, AudioOutput, EventInPlace, EventInput, EventOutput, PortIndex, index,
};
use crate::rate_limiter::{EventPortState, EventWriter};
use arrayvec::ArrayVec;
use tutti_buffers::{Block, ChannelCount, Float, Planes, PlanesMut};
use tutti_events::{Events, EventsError, EventsMut, Timed};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

/// [`PortViews::set_rest_slots`] was not given one slot for each output channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{slots} rest slots for the {channels} channels of the audio outputs and in-place ports")]
pub struct RestSlotsError {
    /// The channels of the audio outputs and in-place ports.
    pub channels: usize,
    /// The slots given.
    pub slots: usize,
}

/// Why [`Io::new`] made no [`Io`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum IoError {
    /// The block has no frames. A processor is never called with none.
    #[error("a block holds at least one frame")]
    EmptyBlock,
    /// An audio buffer is shorter than the block.
    #[error("{kind} port {port} has {len} frames, fewer than the block's {frames}")]
    ShortBuffer {
        /// The kind of the port.
        kind: PortKind,
        /// Its position among the ports of that kind.
        port: usize,
        /// The frames in its buffer.
        len: usize,
        /// The frames of the block.
        frames: usize,
    },
    /// The events at a port are out of order, outside the block or too many for its buffer.
    #[error("the events of {kind} port {port} do not fit the block")]
    Events {
        /// The kind of the port.
        kind: PortKind,
        /// Its position among the ports of that kind.
        port: usize,
        /// What is wrong with them.
        #[source]
        error: EventsError,
    },
}

/// The delay, in frames, that every output of a graph is brought up to.
///
/// It is the graph's one overall latency: the largest [`Arrival`] at any output. It is its own
/// type so that it cannot be passed where an
/// [`Arrival`] is wanted. A node author needs it only to build an [`OutputFrame`] in a test.
///
/// ```
/// use tutti_graph_node::Alignment;
/// use tutti_units::Samples;
///
/// assert_eq!(Alignment::new(Samples::new(256)).get(), Samples::new(256));
/// assert_eq!(Alignment::ZERO.get(), Samples::ZERO);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Alignment(Samples);

impl Alignment {
    /// The graph has no latency.
    pub const ZERO: Self = Self(Samples::ZERO);

    /// Creates an alignment of `frames` frames. See [`Alignment`] for an example.
    #[must_use]
    pub const fn new(frames: Samples) -> Self {
        Self(frames)
    }

    /// Returns the alignment in frames.
    ///
    /// See [`Alignment`] for an example.
    #[must_use]
    pub const fn get(self) -> Samples {
        self.0
    }
}

/// How late, in frames, the sound reaching a node already is.
///
/// It is the largest total latency along any path into the node. It is its own type so that it
/// cannot be passed where an [`Alignment`] is wanted.
///
/// ```
/// use tutti_graph_node::Arrival;
/// use tutti_units::Samples;
///
/// assert_eq!(Arrival::new(Samples::new(192)).get(), Samples::new(192));
/// assert_eq!(Arrival::ZERO.get(), Samples::ZERO);
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Arrival(Samples);

impl Arrival {
    /// A node with nothing wired into it.
    pub const ZERO: Self = Self(Samples::ZERO);

    /// Creates an arrival of `frames` frames. See [`Arrival`] for an example.
    #[must_use]
    pub const fn new(frames: Samples) -> Self {
        Self(frames)
    }

    /// Returns the arrival in frames.
    ///
    /// See [`Arrival`] for an example.
    #[must_use]
    pub const fn get(self) -> Samples {
        self.0
    }
}

/// Where a block sits in time: what [`Io::output_frame`] is worked out from.
///
/// A node author builds one only to test a node. Zero for all three parts means the start of a
/// graph with no latency.
///
/// The parts are the frames rendered before this block, the graph's [`Alignment`] and the node's
/// [`Arrival`]. They have three types, so swapping two does not compile.
///
/// # Examples
///
/// A node whose input is 64 frames ahead of the latest path comes out 64 frames later:
///
/// ```
/// use tutti_graph_node::{Alignment, Arrival, OutputFrame};
/// use tutti_units::{Frame, Samples};
///
/// let output = OutputFrame::new(
///     Frame::new(1_000),
///     Alignment::new(Samples::new(256)),
///     Arrival::new(Samples::new(192)),
/// );
/// assert_eq!(output.block_start(), Frame::new(1_000));
/// assert_eq!(output.frame(), Frame::new(1_064));
/// ```
///
/// Passing an arrival where the alignment goes is a type error:
///
/// ```compile_fail
/// use tutti_graph_node::{Alignment, Arrival, OutputFrame};
/// use tutti_units::{Frame, Samples};
///
/// let _ = OutputFrame::new(
///     Frame::new(1_000),
///     Arrival::new(Samples::new(192)),
///     Alignment::new(Samples::new(256)),
/// );
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OutputFrame {
    block_start: Frame,
    alignment: Alignment,
    arrival: Arrival,
    /// The output frame after the last one of the node's call in the block before.
    previous_end: Option<Frame>,
}

impl OutputFrame {
    /// Creates the facts of one block. See [`OutputFrame`] for an example.
    ///
    /// `block_start` is the number of frames rendered before this block.
    #[must_use]
    pub const fn new(block_start: Frame, alignment: Alignment, arrival: Arrival) -> Self {
        Self {
            block_start,
            alignment,
            arrival,
            previous_end: None,
        }
    }

    /// Records where the node's call in the block before ended.
    ///
    /// `end` is the output frame after the last frame of that call. It is `None`, as
    /// [`new`](Self::new) leaves it, on a node's first call and after it was skipped.
    /// [`Io::output_follows_on`] compares it with this block's frame.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::{Alignment, Arrival, OutputFrame};
    /// use tutti_units::Frame;
    ///
    /// let first = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
    /// // The next block, 64 frames on, of a node that was called in the first one.
    /// let second = OutputFrame::new(Frame::new(64), Alignment::ZERO, Arrival::ZERO)
    ///     .following(Some(Frame::new(64)));
    /// assert_ne!(first, second);
    /// ```
    #[must_use]
    pub const fn following(self, end: Option<Frame>) -> Self {
        Self {
            previous_end: end,
            ..self
        }
    }

    /// Returns the frame the block starts at.
    ///
    /// See [`OutputFrame`] for an example.
    #[must_use]
    pub const fn block_start(self) -> Frame {
        self.block_start
    }

    /// Returns the output frame: the block start plus the alignment, less the arrival.
    ///
    /// An output of the graph gets the block's own start. A node with nothing wired into it gets
    /// the block start plus the alignment.
    ///
    /// The result stops at frame 0. So a node whose input arrives later than the alignment reads 0
    /// until the render is that far in. See [`OutputFrame`] for an example.
    #[must_use]
    pub const fn frame(self) -> Frame {
        let ahead = self
            .block_start
            .get()
            .saturating_add(self.alignment.get().get() as u64);
        Frame::new(ahead.saturating_sub(self.arrival.get().get() as u64))
    }
}

/// The buffers of a node's ports for one call. Code that renders a graph builds it.
///
/// A node author never sees it: a processor gets an [`Io`] over it.
///
/// The buffers are pushed one port at a time, in the order of the node's
/// [`Declaration`](crate::Declaration), so a position in a list is a port index. [`Io`] narrows
/// each buffer to the block's frames.
///
/// After the call, read what the node reported: which outputs it
/// [marked silent](Self::audio_output_silent_flags) and whether it
/// [reported idle](Self::has_reported_idle).
///
/// # Examples
///
/// One call of a node with a mono output, built by hand:
///
/// ```
/// use tutti_buffers::{ChannelCount, PlanesMut};
/// use tutti_graph_node::{Alignment, Arrival, Io, OutputFrame, PortViews};
/// use tutti_units::{Frame, Samples};
///
/// let mut samples = [0.0f32; 8];
/// let mut views = PortViews::new();
/// views.push_audio_output(PlanesMut::new(&mut samples, ChannelCount::MONO).unwrap())?;
/// let start = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
/// let io = Io::new(&mut views, Samples::new(8), start)?;
/// assert_eq!(io.block_frames(), Samples::new(8));
/// assert!(!views.has_reported_idle());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct PortViews<'b, F: Float> {
    audio_inputs: ArrayVec<Planes<'b, F>, MAX_PORTS_PER_KIND>,
    /// Whether each audio input is silent: its view reads as exact zeros.
    input_silent: PortFlags,
    audio_outputs: ArrayVec<PlanesMut<'b, F>, MAX_PORTS_PER_KIND>,
    /// Whether the node marked each audio output silent during the call.
    output_silent: PortFlags,
    audio_in_place: ArrayVec<PlanesMut<'b, F>, MAX_PORTS_PER_KIND>,
    /// Whether the input of each in-place audio port was silent, and so zero-filled for the call.
    in_place_silent: PortFlags,
    /// The stored events of each event input.
    event_inputs: ArrayVec<&'b [Timed<Ump>], MAX_PORTS_PER_KIND>,
    event_outputs: ArrayVec<EventPort<'b>, MAX_PORTS_PER_KIND>,
    event_in_place: ArrayVec<EventPort<'b>, MAX_PORTS_PER_KIND>,
    /// Whether the node reported idle during the call.
    idle: bool,
    /// Where [`Io::rest_audio`] puts each channel's value: the channels of the audio outputs in
    /// port order, then those of the in-place audio ports. Empty where the caller lends none.
    rest: &'b mut [F],
    /// Whether the events the in-place event ports hold were counted against their rates: once
    /// per table, by the first [`Io::new`] over it.
    stored_counted: bool,
}

/// A writable event port: its slots, and the count of events stored in them with its rate limiter.
#[derive(Debug)]
struct EventPort<'b> {
    slots: &'b mut [Timed<Ump>],
    state: &'b mut EventPortState,
}

impl EventPort<'_> {
    #[track_caller]
    fn writer(&mut self, frames: Samples, block_start: Frame) -> EventWriter<'_> {
        let (len, limiter) = self.state.parts();
        let events = EventsMut::new(self.slots, len, frames).expect(
            "Io::new checked that a port's events are sorted, inside the block and its slots",
        );
        EventWriter::new(events, limiter, block_start)
    }
}

impl<F: Float> PortViews<'_, F> {
    /// Checks that every view holds a call of `frames` frames (see [`Io::new`]).
    fn check(&self, frames: Samples) -> Result<(), IoError> {
        // A view with no channels holds no frames, whatever the block.
        let counted_frames = |view_frames: Samples, channels: ChannelCount| {
            (channels != ChannelCount::EMPTY).then_some(view_frames)
        };
        // The first port of a kind whose view holds fewer than `frames`, as the error.
        let short_buffer_error = |kind: PortKind, port: usize, view: (Samples, ChannelCount)| {
            counted_frames(view.0, view.1)
                .filter(|&len| len < frames)
                .map(|len| IoError::ShortBuffer {
                    kind,
                    port,
                    len: len.get(),
                    frames: frames.get(),
                })
        };
        let inputs = self.audio_inputs.iter().enumerate().map(|(port, view)| {
            short_buffer_error(PortKind::AudioInput, port, (view.frames(), view.channels()))
        });
        let outputs = self.audio_outputs.iter().enumerate().map(|(port, view)| {
            short_buffer_error(
                PortKind::AudioOutput,
                port,
                (view.frames(), view.channels()),
            )
        });
        let in_place = self.audio_in_place.iter().enumerate().map(|(port, view)| {
            short_buffer_error(
                PortKind::AudioInPlace,
                port,
                (view.frames(), view.channels()),
            )
        });
        if let Some(error) = inputs.chain(outputs).chain(in_place).flatten().next() {
            return Err(error);
        }
        let events_error =
            |kind: PortKind, port: usize, error: EventsError| IoError::Events { kind, port, error };
        for (port, stored) in self.event_inputs.iter().enumerate() {
            Events::new(stored, frames)
                .map_err(|error| events_error(PortKind::EventInput, port, error))?;
        }
        for (kind, ports) in [
            (PortKind::EventOutput, &self.event_outputs),
            (PortKind::EventInPlace, &self.event_in_place),
        ] {
            for (port, EventPort { slots, state }) in ports.iter().enumerate() {
                let len = state.len();
                let stored = slots.get(..len).ok_or(EventsError::PastSlots {
                    len,
                    slots: slots.len(),
                });
                stored
                    .and_then(|stored| Events::new(stored, frames).map(|_| ()))
                    .map_err(|error| events_error(kind, port, error))?;
            }
        }
        Ok(())
    }
}

impl<'b, F: Float> PortViews<'b, F> {
    /// Creates the `Io` of one call. Code that renders a graph calls this, not a node.
    ///
    /// It checks every buffer once and allocates nothing. See [`PortViews`] for an example.
    ///
    /// # Errors
    ///
    /// - [`IoError::EmptyBlock`] if `frames` is zero.
    /// - [`IoError::ShortBuffer`] if an audio buffer is shorter than the block.
    /// - [`IoError::Events`] if the events at a port do not fit the block.
    #[must_use]
    pub fn new() -> Self {
        Self {
            audio_inputs: ArrayVec::new(),
            input_silent: PortFlags::NONE,
            audio_outputs: ArrayVec::new(),
            output_silent: PortFlags::NONE,
            audio_in_place: ArrayVec::new(),
            in_place_silent: PortFlags::NONE,
            event_inputs: ArrayVec::new(),
            event_outputs: ArrayVec::new(),
            event_in_place: ArrayVec::new(),
            idle: false,
            rest: &mut [],
            stored_counted: false,
        }
    }

    /// Adds the next audio input: its buffer, and whether it is silent in this block.
    ///
    /// A silent input's buffer must read as exact zeros over the block. A renderer passes one
    /// shared buffer of silence.
    ///
    /// See [`PortViews`] for an example of building a table.
    ///
    /// # Errors
    ///
    /// Returns [`TooManyPorts`] if the table already has [`MAX_PORTS_PER_KIND`] audio inputs.
    pub fn push_audio_input(
        &mut self,
        buffer: Planes<'b, F>,
        silent: bool,
    ) -> Result<(), TooManyPorts> {
        self.audio_inputs
            .try_push(buffer)
            .map_err(|_| too_many_ports(PortKind::AudioInput))?;
        self.input_silent.set(self.audio_inputs.len() - 1, silent);
        Ok(())
    }

    /// Adds the next audio output's buffer. See [`PortViews`] for an example.
    ///
    /// # Errors
    ///
    /// Returns [`TooManyPorts`] if the table already has [`MAX_PORTS_PER_KIND`] audio outputs.
    pub fn push_audio_output(&mut self, buffer: PlanesMut<'b, F>) -> Result<(), TooManyPorts> {
        self.audio_outputs
            .try_push(buffer)
            .map_err(|_| too_many_ports(PortKind::AudioOutput))?;
        Ok(())
    }

    /// Adds the next event input: its events, sorted and each before the end of the block.
    ///
    /// See [`PortViews`] for an example of building a table.
    ///
    /// # Errors
    ///
    /// Returns [`TooManyPorts`] if the table already has [`MAX_PORTS_PER_KIND`] event inputs.
    pub fn push_event_input(&mut self, stored: &'b [Timed<Ump>]) -> Result<(), TooManyPorts> {
        self.event_inputs
            .try_push(stored)
            .map_err(|_| too_many_ports(PortKind::EventInput))
    }

    /// Adds the next event output: its buffer and its state.
    ///
    /// The state's count is zero on entry. Pushes are checked against its rate. See [`PortViews`]
    /// for an example of building a table, and [`RateLimiter`](crate::RateLimiter) for a port's
    /// state.
    ///
    /// # Errors
    ///
    /// Returns [`TooManyPorts`] if the table already has [`MAX_PORTS_PER_KIND`] event outputs.
    pub fn push_event_output(
        &mut self,
        slots: &'b mut [Timed<Ump>],
        state: &'b mut EventPortState,
    ) -> Result<(), TooManyPorts> {
        self.event_outputs
            .try_push(EventPort { slots, state })
            .map_err(|_| too_many_ports(PortKind::EventOutput))
    }

    /// Adds the next in-place audio port: its buffer, and whether its input is silent.
    ///
    /// The buffer holds the sum of the port's wires, and the node leaves its output there. A silent
    /// input's buffer is filled with zeros over the block. See [`PortViews`] for an example of
    /// building a table.
    ///
    /// # Errors
    ///
    /// Returns [`TooManyPorts`] if the table already has [`MAX_PORTS_PER_KIND`] in-place audio
    /// ports.
    pub fn push_audio_in_place(
        &mut self,
        buffer: PlanesMut<'b, F>,
        silent: bool,
    ) -> Result<(), TooManyPorts> {
        self.audio_in_place
            .try_push(buffer)
            .map_err(|_| too_many_ports(PortKind::AudioInPlace))?;
        self.in_place_silent
            .set(self.audio_in_place.len() - 1, silent);
        Ok(())
    }

    /// Adds the next in-place event port: its buffer and its state.
    ///
    /// The buffer holds the merged events of the port's wires, and the state's count says how many.
    /// The node leaves its output there. The stored events count against the port's rate, once,
    /// when the first [`Io`] over this table is made. So the node can push only what is left.
    ///
    /// See [`PortViews`] for an example of building a table.
    ///
    /// # Errors
    ///
    /// Returns [`TooManyPorts`] if the table already has [`MAX_PORTS_PER_KIND`] in-place event
    /// ports.
    pub fn push_event_in_place(
        &mut self,
        slots: &'b mut [Timed<Ump>],
        state: &'b mut EventPortState,
    ) -> Result<(), TooManyPorts> {
        self.event_in_place
            .try_push(EventPort { slots, state })
            .map_err(|_| too_many_ports(PortKind::EventInPlace))
    }

    /// Returns, for each audio output in order, whether the node marked it silent.
    ///
    /// A marked output was left unwritten, and reads as silence.
    pub fn audio_output_silent_flags(&self) -> impl ExactSizeIterator<Item = bool> + '_ {
        let flags = self.output_silent;
        (0..self.audio_outputs.len()).map(move |port| flags.get(port))
    }

    /// Lends the slots that the node's [rest values](Io::rest_audio) go into.
    ///
    /// There is one for each channel of each audio output, in port order, then of each in-place
    /// audio port. Call it after the audio ports are pushed, with every slot `+0.0`. A table with
    /// no slots keeps no rest value, so a renderer that skips idle nodes lends them.
    ///
    /// # Errors
    ///
    /// Returns [`RestSlotsError`] if the number of slots is not the number of channels. The table
    /// is then unchanged.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_buffers::{ChannelCount, PlanesMut};
    /// use tutti_graph_node::PortViews;
    ///
    /// let mut samples = [0.0f32; 16];
    /// let mut slots = [0.0f32; 2];
    /// let mut wrong = [0.0f32; 3];
    /// let mut views = PortViews::new();
    /// views.push_audio_output(PlanesMut::new(&mut samples, ChannelCount::STEREO).unwrap())?;
    /// assert!(views.set_rest_slots(&mut wrong).is_err());
    /// assert!(views.set_rest_slots(&mut slots).is_ok());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn set_rest_slots(&mut self, slots: &'b mut [F]) -> Result<(), RestSlotsError> {
        let channels = self
            .audio_outputs
            .iter()
            .chain(&self.audio_in_place)
            .map(|buffer| buffer.channels().count())
            .sum();
        if slots.len() != channels {
            return Err(RestSlotsError {
                channels,
                slots: slots.len(),
            });
        }
        self.rest = slots;
        Ok(())
    }

    /// Returns whether the node reported idle in the call.
    #[must_use]
    pub const fn has_reported_idle(&self) -> bool {
        self.idle
    }
}

impl<F: Float> Default for PortViews<'_, F> {
    fn default() -> Self {
        Self::new()
    }
}

/// One flag for each port of a kind: at most [`MAX_PORTS_PER_KIND`], so one bit each of a word.
#[derive(Clone, Copy, Debug, Default)]
struct PortFlags(u64);

const _: () = assert!(MAX_PORTS_PER_KIND <= u64::BITS as usize);

impl PortFlags {
    const NONE: Self = Self(0);

    /// The flag of the port at `position`, below [`MAX_PORTS_PER_KIND`].
    const fn get(self, position: usize) -> bool {
        self.0 >> position & 1 == 1
    }

    /// Sets the flag of the port at `position`, below [`MAX_PORTS_PER_KIND`].
    const fn set(&mut self, position: usize, on: bool) {
        let bit = 1 << position;
        if on {
            self.0 |= bit;
        } else {
            self.0 &= !bit;
        }
    }
}

fn too_many_ports(kind: PortKind) -> TooManyPorts {
    TooManyPorts {
        port_kind: kind,
        count: MAX_PORTS_PER_KIND + 1,
    }
}

/// The entry of `table` at `port`, or a panic that names the port.
///
/// The one check of a port index, a bounds compare against the node's own table, is the same in
/// every build. A node's fuse turns the panic into silence.
#[track_caller]
fn port_at<T>(table: &[T], port: usize, kind: PortKind) -> &T {
    match table.get(port) {
        Some(entry) => entry,
        None => port_out_of_range(port, table.len(), kind),
    }
}

/// [`port_at`], writable.
#[track_caller]
fn port_at_mut<T>(table: &mut [T], port: usize, kind: PortKind) -> &mut T {
    let len = table.len();
    match table.get_mut(port) {
        Some(entry) => entry,
        None => port_out_of_range(port, len, kind),
    }
}

#[cold]
#[track_caller]
fn port_out_of_range(port: usize, len: usize, kind: PortKind) -> ! {
    panic!("{kind} port {port} is out of range: the node has {len}")
}

/// `planes` narrowed to the first `frames` frames.
fn narrow_planes<'b, F: Float>(planes: &Planes<'b, F>, frames: Samples) -> Planes<'b, F> {
    if planes.channels() == ChannelCount::EMPTY {
        return Planes::default();
    }
    planes.slice(..frames.get())
}

/// The writable `planes` narrowed to the first `frames` frames.
fn narrow_planes_mut<'p, F: Float>(
    planes: &'p mut PlanesMut<'_, F>,
    frames: Samples,
) -> PlanesMut<'p, F> {
    if planes.channels() == ChannelCount::EMPTY {
        return PlanesMut::default();
    }
    planes.slice_mut(..frames.get())
}

/// The inputs, outputs, events and time of one block, as a processor sees them.
///
/// A processor gets one in [`process`](crate::Processor::process) and keeps nothing from it after
/// the call. Ask for a port by the index its declaration gave you.
///
/// Every audio buffer is a set of *planes*, one slice of samples per channel. Each is as long as
/// [the block](Self::block_frames).
///
/// # Examples
///
/// See the nodes on the [crate page](crate#the-smallest-node-a-gain).
///
/// # Port indices
///
/// An index is looked up in this node's own ports, with one bounds check that is the same in every
/// build. An index that is out of range panics, and the graph catches the panic and silences the
/// node. An index in range means the node's own port at that position.
#[derive(Debug)]
pub struct Io<'a, 'b, F: Float> {
    views: &'a mut PortViews<'b, F>,
    frames: Samples,
    frame: Frame,
    /// Whether `frame` is where the node's call in the block before ended.
    follows_on: bool,
    /// The frame the block starts at, against which pushed events are checked for their rate.
    block_start: Frame,
}

impl<'a, 'b, F: Float> Io<'a, 'b, F> {
    /// The `Io` of a call over `views`, for a block of `frames` frames whose output frame is
    /// `output`.
    ///
    /// The renderer's constructor. It checks every view once, with no allocation: each audio view
    /// holds `frames` frames, and the events stored at each event port are sorted, inside the block
    /// and within the port's slots. The accessors rely on it.
    ///
    /// # Errors
    ///
    /// [`IoError::EmptyBlock`] when `frames` is zero, [`IoError::ShortBuffer`] for an audio view
    /// shorter than the block, and [`IoError::Events`] for a port whose events do not fit it.
    pub fn new(
        views: &'a mut PortViews<'b, F>,
        frames: Samples,
        output: OutputFrame,
    ) -> Result<Self, IoError> {
        if frames.is_zero() {
            return Err(IoError::EmptyBlock);
        }
        views.check(frames)?;
        if !views.stored_counted {
            views.stored_counted = true;
            let start = output.block_start();
            for EventPort { slots, state } in &mut views.event_in_place {
                let (len, limiter) = state.parts();
                let stored = slots.get(..*len).unwrap_or(slots);
                limiter.count(stored.iter().map(|event| event.offset), start);
            }
        }
        Ok(Self {
            views,
            frames,
            frame: output.frame(),
            follows_on: output.previous_end == Some(output.frame()),
            block_start: output.block_start(),
        })
    }

    /// Returns the block's length in frames, from one to the render's largest block.
    #[must_use]
    pub const fn block_frames(&self) -> Samples {
        self.frames
    }

    /// Returns the frame at which this block's first input frame is heard at the graph's outputs.
    ///
    /// Use it to place things in time: to start a clip, read a transport position or stamp a meter
    /// reading. Nodes whose sound arrives at the outputs together get the same value. For a node
    /// with no output, it is when its input is heard, whatever its own latency.
    ///
    /// The block is never split for a loop or a tempo change. The sample rate is in
    /// [`RenderConfig`](crate::RenderConfig).
    ///
    /// See [`OutputFrame`] for how it is worked out.
    #[must_use]
    pub const fn output_frame(&self) -> Frame {
        self.frame
    }

    /// Returns whether this block carries straight on from the last one the node processed.
    ///
    /// That is, the node was called in the block before, and [`output_frame`](Self::output_frame)
    /// is the frame after that call's last. When it is `false`, a node that reads something by its
    /// output frame (a clip, a metronome, a synced delay) starts afresh from that frame.
    ///
    /// It is `false`:
    ///
    /// - on a processor's first call;
    /// - on the first call after the node was [skipped](Self::report_idle);
    /// - on the first call after a latency change moved the node's output frame. A change to the
    ///   graph that moves no latency, or adds the same to the alignment and the arrival, does not
    ///   count;
    /// - while the output frame stays at 0 (see [`OutputFrame::frame`]), and in the block that
    ///   leaves 0 unless it starts where the last one ended.
    ///
    /// It says nothing about the transport. A locate or a loop changes what a frame means, not the
    /// frame.
    #[must_use]
    pub const fn output_follows_on(&self) -> bool {
        self.follows_on
    }

    /// Returns whether an audio input is silent in this block: every sample is exactly zero.
    ///
    /// A silent input still has planes, full of zeros. So a node that never asks gets the same
    /// result. Use it to skip work, or to know when to [report idle](Self::report_idle). With
    /// [`audio`](Self::audio) in hand, use [`AudioInputs::is_silent`].
    ///
    /// # Panics
    ///
    /// Panics if the node has no such port.
    ///
    /// See [`report_idle`](Self::report_idle) for an example.
    #[must_use]
    #[track_caller]
    pub fn audio_input_is_silent(&self, port: AudioInput) -> bool {
        // The port's buffer bounds the index: a flag is read only for a port the node has.
        let _ = port_at(
            &self.views.audio_inputs,
            port.position(),
            PortKind::AudioInput,
        );
        self.views.input_silent.get(port.position())
    }

    /// Returns whether the input of an in-place audio port is silent in this block.
    ///
    /// Its buffer is then full of zeros.
    ///
    /// # Panics
    ///
    /// Panics if the node has no such port.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::{AudioInPlace, Io};
    ///
    /// fn halve(io: &mut Io<'_, '_, f32>, port: AudioInPlace) {
    ///     if io.audio_in_place_is_silent(port) {
    ///         return; // Zeros stay zeros.
    ///     }
    ///     for sample in io.audio_in_place(port).plane_mut(0) {
    ///         *sample *= 0.5;
    ///     }
    /// }
    /// ```
    #[must_use]
    #[track_caller]
    pub fn audio_in_place_is_silent(&self, port: AudioInPlace) -> bool {
        let _ = port_at(
            &self.views.audio_in_place,
            port.position(),
            PortKind::AudioInPlace,
        );
        self.views.in_place_silent.get(port.position())
    }

    /// Marks an audio output silent for this block, so that it need not be written.
    ///
    /// Everything that reads it gets exact zeros. Mark it only when every sample you would write is
    /// `+0.0`. A sample written after the mark is not read.
    ///
    /// # Panics
    ///
    /// Panics if the node has no such port.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::{AudioInput, AudioOutput, Io};
    ///
    /// fn halve(io: &mut Io<'_, '_, f32>, input: AudioInput, output: AudioOutput) {
    ///     if io.audio_input_is_silent(input) {
    ///         io.silence_audio_output(output);
    ///         return;
    ///     }
    ///     let (inputs, mut outputs) = io.audio();
    ///     let from = inputs.get(input);
    ///     let mut to = outputs.get_mut(output);
    ///     for (x, y) in from.plane(0).iter().zip(to.plane_mut(0)) {
    ///         *y = x * 0.5;
    ///     }
    /// }
    /// ```
    #[track_caller]
    pub fn silence_audio_output(&mut self, port: AudioOutput) {
        let _ = port_at(
            &self.views.audio_outputs,
            port.position(),
            PortKind::AudioOutput,
        );
        self.views.output_silent.set(port.position(), true);
    }

    /// Says what value an output channel stays at while the node is skipped.
    ///
    /// Call it with [`report_idle`](Self::report_idle), in the same call. From the next block on,
    /// every sample of the channel reads as `value`, exactly. A channel not named rests at `+0.0`.
    ///
    /// It lets a source of a constant, or a gate that stays high, be skipped. The samples of this
    /// block are still what the node writes, so they may ramp towards `value`. A node that only
    /// approaches a value must reach it exactly before it reports.
    ///
    /// # Panics
    ///
    /// Panics if the node has no such port, or the port has no such channel.
    ///
    /// See [`Processor::wakes`](crate::Processor::wakes) for an example.
    #[track_caller]
    pub fn rest_audio<S: Into<AudioSource>>(&mut self, port: S, channel: usize, value: F) {
        let views = &mut *self.views;
        let width = |buffers: &[PlanesMut<'_, F>]| {
            buffers
                .iter()
                .map(|buffer| buffer.channels().count())
                .sum::<usize>()
        };
        let (channels, before) = match port.into() {
            AudioSource::Output(port) => {
                let position = port.position();
                let buffer = port_at(&views.audio_outputs, position, PortKind::AudioOutput);
                let channels = buffer.channels().count();
                let before = width(views.audio_outputs.get(..position).unwrap_or_default());
                (channels, before)
            }
            AudioSource::InPlace(port) => {
                let position = port.position();
                let buffer = port_at(&views.audio_in_place, position, PortKind::AudioInPlace);
                let channels = buffer.channels().count();
                let before = width(&views.audio_outputs)
                    + width(views.audio_in_place.get(..position).unwrap_or_default());
                (channels, before)
            }
        };
        assert!(
            channel < channels,
            "channel {channel} of a port of {channels} channels"
        );
        if let Some(slot) = views.rest.get_mut(before + channel) {
            *slot = value;
        }
    }

    /// Says that the node has nothing to do until something changes, so it need not be called.
    ///
    /// A report lasts for one call: by not calling this, a node says it is not idle. By calling it,
    /// the node promises this. While its audio inputs stay silent and no event arrives, and nothing
    /// it watches changes and no frame it waits for comes:
    ///
    /// - its outputs stay silent, or at the values given to [`rest_audio`](Self::rest_audio);
    /// - it sends no event;
    /// - its state does not change.
    ///
    /// The graph then skips it. It is called again when an input has sound, an event arrives or
    /// [`wakes`](crate::Processor::wakes) returns `true`. A node that keeps time catches up from
    /// [`output_frame`](Self::output_frame), and [`output_follows_on`](Self::output_follows_on) is
    /// `false` in that call.
    ///
    /// # Examples
    ///
    /// A gain with nothing to do while its input is silent:
    ///
    /// ```
    /// use tutti_graph_node::{AudioInput, AudioOutput, Io, Processor};
    ///
    /// struct Halve {
    ///     input: AudioInput,
    ///     output: AudioOutput,
    /// }
    ///
    /// impl Processor<f32> for Halve {
    ///     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
    ///         let silent = io.audio_input_is_silent(self.input);
    ///         let (inputs, mut outputs) = io.audio();
    ///         let from = inputs.get(self.input);
    ///         let mut to = outputs.get_mut(self.output);
    ///         for (x, y) in from.plane(0).iter().zip(to.plane_mut(0)) {
    ///             *y = x * 0.5;
    ///         }
    ///         if silent {
    ///             io.report_idle();
    ///         }
    ///     }
    /// }
    /// ```
    ///
    /// # When not to report it
    ///
    /// - While something is still moving, such as a fade or an echo dying away. Report once it has
    ///   ended, or if the next call can move it on by the frames skipped.
    /// - While an output should stay at a value other than zero, unless you name it with
    ///   `rest_audio`. A skipped node's outputs do not repeat its last block.
    /// - While an event is still to be sent. A skipped node sends none.
    /// - When it watches something outside its ports and does not override `wakes`. It would never
    ///   hear a change.
    ///
    /// A node may report idle in the call in which its sound ends or it sends its last event.
    ///
    /// # How a mistake is caught
    ///
    /// In a debug build, the graph checks some reports: one made while there is sound, and any from
    /// a node with an event output. It calls the node once more instead of skipping it. If the node
    /// then writes anything but its rest value, or sends an event, the graph counts it in its
    /// metrics and logs an error. Its outputs are still those of a skipped node.
    ///
    /// It is the same idea as `CLAP_PROCESS_SLEEP` in the CLAP plugin format.
    pub fn report_idle(&mut self) {
        self.views.idle = true;
    }

    /// What [`Processor::end`](crate::Processor::end) does unless a node overrides it: silence on
    /// every audio output and in-place port, and no event left at an in-place event port.
    pub(crate) fn release_nothing(&mut self) {
        let frames = self.frames;
        for position in 0..self.views.audio_outputs.len() {
            self.views.output_silent.set(position, true);
        }
        for buffer in &mut self.views.audio_in_place {
            narrow_planes_mut(buffer, frames).silence();
        }
        let block_start = self.block_start;
        for port in &mut self.views.event_in_place {
            port.writer(frames, block_start).retain(|_| false);
        }
    }

    /// Returns all the audio inputs and all the audio outputs, to use at the same time.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::{AudioInput, AudioOutput, Io};
    ///
    /// fn copy(io: &mut Io<'_, '_, f32>, input: AudioInput, output: AudioOutput) {
    ///     let (inputs, mut outputs) = io.audio();
    ///     let from = inputs.get(input);
    ///     outputs.get_mut(output).plane_mut(0).copy_from_slice(from.plane(0));
    /// }
    /// ```
    pub fn audio(&mut self) -> (AudioInputs<'_, 'b, F>, AudioOutputs<'_, 'b, F>) {
        let frames = self.frames;
        let PortViews {
            audio_inputs,
            audio_outputs,
            input_silent,
            ..
        } = &mut *self.views;
        (
            AudioInputs {
                buffers: audio_inputs,
                silent: *input_silent,
                frames,
            },
            AudioOutputs {
                buffers: audio_outputs,
                frames,
            },
        )
    }

    /// Returns one audio input: a slice of samples for each channel.
    ///
    /// It borrows the `Io`, so to read one port while you write another, use
    /// [`audio`](Self::audio) or [`audio_block`](Self::audio_block).
    ///
    /// # Panics
    ///
    /// Panics if the node has no such port.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::{AudioInput, Io};
    ///
    /// /// Returns the loudest sample of the first channel.
    /// fn peak(io: &Io<'_, '_, f32>, input: AudioInput) -> f32 {
    ///     io.audio_input(input).plane(0).iter().fold(0.0, |peak, x| peak.max(x.abs()))
    /// }
    /// ```
    #[must_use]
    #[track_caller]
    pub fn audio_input(&self, port: AudioInput) -> Planes<'_, F> {
        let planes = port_at(
            &self.views.audio_inputs,
            port.position(),
            PortKind::AudioInput,
        );
        narrow_planes(planes, self.frames)
    }

    /// Returns one audio output to write: a slice of samples for each channel.
    ///
    /// Write every sample. On entry it holds nothing to read: a graph fills it with silence, or with
    /// NaN in a debug build.
    ///
    /// # Panics
    ///
    /// Panics if the node has no such port.
    ///
    /// See the oscillator on [`Node::prepare`](crate::Node::prepare) for an example.
    #[track_caller]
    pub fn audio_output(&mut self, port: AudioOutput) -> PlanesMut<'_, F> {
        let frames = self.frames;
        let planes = port_at_mut(
            &mut self.views.audio_outputs,
            port.position(),
            PortKind::AudioOutput,
        );
        narrow_planes_mut(planes, frames)
    }

    /// Returns one input and one output together as a [`Block`].
    ///
    /// # Panics
    ///
    /// Panics if the node has no such input or output.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::{AudioInput, AudioOutput, Io};
    ///
    /// fn frames_of(io: &mut Io<'_, '_, f32>, input: AudioInput, output: AudioOutput) -> usize {
    ///     io.audio_block(input, output).frames().get()
    /// }
    /// ```
    #[track_caller]
    pub fn audio_block(&mut self, input: AudioInput, output: AudioOutput) -> Block<'_, F> {
        let frames = self.frames;
        let input = narrow_planes(
            port_at(
                &self.views.audio_inputs,
                input.position(),
                PortKind::AudioInput,
            ),
            frames,
        );
        let output = narrow_planes_mut(
            port_at_mut(
                &mut self.views.audio_outputs,
                output.position(),
                PortKind::AudioOutput,
            ),
            frames,
        );
        Block::new(input, output).expect("Io::new checked that every view holds the block's frames")
    }

    /// Returns the events at an event input, sorted by offset.
    ///
    /// Every offset is before [the block's end](Self::block_frames). It borrows the `Io`, so finish
    /// with the events before you write audio. See the gate on the
    /// [crate page](crate#events) for an example.
    ///
    /// # Panics
    ///
    /// Panics if the node has no such port.
    #[must_use]
    #[track_caller]
    pub fn event_input(&self, port: EventInput) -> Events<'_, Ump> {
        let stored = port_at(
            &self.views.event_inputs,
            port.position(),
            PortKind::EventInput,
        );
        Events::new(stored, self.frames)
            .expect("Io::new checked that an input's events are sorted and inside the block")
    }

    /// Returns a writer for an event output. The port starts each block empty.
    ///
    /// A push fails if it is past the block, out of order, past the buffer, or past the port's
    /// rate: that many events in any span of one largest block
    /// ([`MaxBlock`](tutti_buffers::MaxBlock)).
    ///
    /// # Panics
    ///
    /// Panics if the node has no such port.
    ///
    /// See [`EventWriter`] for an example.
    #[track_caller]
    pub fn event_output(&mut self, port: EventOutput) -> EventWriter<'_> {
        let (frames, block_start) = (self.frames, self.block_start);
        port_at_mut(
            &mut self.views.event_outputs,
            port.position(),
            PortKind::EventOutput,
        )
        .writer(frames, block_start)
    }

    /// Returns the buffer of an in-place audio port.
    ///
    /// On entry it holds the sum of the port's wires. What the node leaves in it is its output.
    ///
    /// # Panics
    ///
    /// Panics if the node has no such port.
    ///
    /// See [`Declaration::audio_in_place`](crate::Declaration::audio_in_place) for an example.
    #[track_caller]
    pub fn audio_in_place(&mut self, port: AudioInPlace) -> PlanesMut<'_, F> {
        let frames = self.frames;
        narrow_planes_mut(
            port_at_mut(
                &mut self.views.audio_in_place,
                port.position(),
                PortKind::AudioInPlace,
            ),
            frames,
        )
    }

    /// Returns the events of an in-place event port, to edit.
    ///
    /// On entry they are the events of the port's wires, merged in order. What the node leaves is
    /// its output. It can change them ([`EventWriter::values_mut`]), drop them
    /// ([`EventWriter::retain`]) and add as many as its declaration allows. A push past the port's
    /// rate fails.
    ///
    /// # Panics
    ///
    /// Panics if the node has no such port.
    ///
    /// See [`EventWriter::retain`] for an example.
    #[track_caller]
    pub fn event_in_place(&mut self, port: EventInPlace) -> EventWriter<'_> {
        let (frames, block_start) = (self.frames, self.block_start);
        port_at_mut(
            &mut self.views.event_in_place,
            port.position(),
            PortKind::EventInPlace,
        )
        .writer(frames, block_start)
    }
}

/// All the audio inputs of one call, as [`Io::audio`] returns them.
#[derive(Debug, Clone, Copy)]
pub struct AudioInputs<'a, 'b, F: Float> {
    buffers: &'a [Planes<'b, F>],
    /// Whether each input is silent, as [`Io::audio_input_is_silent`] reads it.
    silent: PortFlags,
    frames: Samples,
}

impl<'b, F: Float> AudioInputs<'_, 'b, F> {
    /// Returns the number of audio inputs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.buffers.len()
    }

    /// Returns whether the node has no audio input.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buffers.is_empty()
    }

    /// Returns one input: a slice for each of its channels, as long as the block.
    ///
    /// # Panics
    ///
    /// Panics if the node has no such port.
    ///
    /// See [`Io::audio`] for an example.
    #[must_use]
    #[track_caller]
    pub fn get(&self, port: AudioInput) -> Planes<'b, F> {
        narrow_planes(
            port_at(self.buffers, port.position(), PortKind::AudioInput),
            self.frames,
        )
    }

    /// Returns whether an input is silent in this block, as [`Io::audio_input_is_silent`] does.
    ///
    /// # Panics
    ///
    /// Panics if the node has no such port.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_node::{AudioInput, Io};
    ///
    /// fn nothing_coming_in(io: &mut Io<'_, '_, f32>, input: AudioInput) -> bool {
    ///     let (inputs, _) = io.audio();
    ///     inputs.is_silent(input)
    /// }
    /// ```
    #[must_use]
    #[track_caller]
    pub fn is_silent(&self, port: AudioInput) -> bool {
        // The port's buffer bounds the index: a flag is read only for a port the node has.
        let _ = port_at(self.buffers, port.position(), PortKind::AudioInput);
        self.silent.get(port.position())
    }

    /// Returns every input in port order, with its index.
    pub fn iter(
        &self,
    ) -> impl ExactSizeIterator<Item = (AudioInput, Planes<'b, F>)>
    + DoubleEndedIterator
    + core::iter::FusedIterator
    + Clone {
        let frames = self.frames;
        self.buffers
            .iter()
            .zip(0..u8::MAX)
            .map(move |(buffer, position)| (index(position), narrow_planes(buffer, frames)))
    }
}

/// All the audio outputs of one call, as [`Io::audio`] returns them.
#[derive(Debug)]
pub struct AudioOutputs<'a, 'b, F: Float> {
    buffers: &'a mut [PlanesMut<'b, F>],
    frames: Samples,
}

impl<'b, F: Float> AudioOutputs<'_, 'b, F> {
    /// Returns the number of audio outputs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.buffers.len()
    }

    /// Returns whether the node has no audio output.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buffers.is_empty()
    }

    /// Returns one output to write.
    ///
    /// Write every sample. On entry it holds nothing to read: a graph fills it with silence, or
    /// with NaN in a debug build.
    ///
    /// # Panics
    ///
    /// Panics if the node has no such port.
    ///
    /// See [`Io::audio`] for an example.
    #[track_caller]
    pub fn get_mut(&mut self, port: AudioOutput) -> PlanesMut<'_, F> {
        narrow_planes_mut(
            port_at_mut(self.buffers, port.position(), PortKind::AudioOutput),
            self.frames,
        )
    }

    /// Returns every output in port order, with its index.
    pub fn iter_mut(&mut self) -> impl ExactSizeIterator<Item = (AudioOutput, PlanesMut<'_, F>)> {
        let frames = self.frames;
        self.buffers
            .iter_mut()
            .zip(0..u8::MAX)
            .map(move |(buffer, position)| (index(position), narrow_planes_mut(buffer, frames)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table lives on the audio thread's stack: with [`MAX_PORTS_PER_KIND`] ports of each kind
    /// it stays within 12 KiB.
    #[test]
    fn a_table_of_six_lists_of_buffers_is_not_larger_than_the_stack_budget() {
        let size = core::mem::size_of::<PortViews<'static, f64>>();
        assert!(size <= 6 * 2 * 1024, "{size}");
    }
}
