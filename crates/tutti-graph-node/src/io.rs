//! [`Io`], the views and the time of one call of [`Processor::process`](crate::Processor::process).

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

/// Why [`PortViews::set_rest_slots`] took no slots: there is not one for each channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{slots} rest slots for the {channels} channels of the audio outputs and in-place ports")]
pub struct RestSlotsError {
    /// The channels of the audio outputs and in-place audio ports.
    pub channels: usize,
    /// The slots given.
    pub slots: usize,
}

/// Why [`Io::new`] made no `Io`: the block or a view of the table does not hold the call.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum IoError {
    /// The block has no frames: a processor is never called with none.
    #[error("a block holds at least one frame")]
    EmptyBlock,
    /// An audio view is shorter than the block.
    #[error("{kind} port {port} has {len} frames, fewer than the block's {frames}")]
    ShortBuffer {
        /// The kind of the port.
        kind: PortKind,
        /// Its position among the ports of that kind.
        port: usize,
        /// The frames of its view.
        len: usize,
        /// The frames of the block.
        frames: usize,
    },
    /// The events stored at an event port are not sorted, inside the block and within its slots.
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

/// The output alignment `A`: the arrival every output of the graph is delayed to.
///
/// It is a count of frames, the largest arrival over the outputs, the one latency of the graph. It
/// is a type of its own so that it cannot be passed where an [`Arrival`] is wanted.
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
    /// No alignment: the graph has no latency.
    pub const ZERO: Self = Self(Samples::ZERO);

    /// The alignment of `frames` frames.
    #[must_use]
    pub const fn new(frames: Samples) -> Self {
        Self(frames)
    }

    /// The alignment in frames.
    #[must_use]
    pub const fn get(self) -> Samples {
        self.0
    }
}

/// The arrival `a(n)` of a node: the largest accumulated latency over its direct input paths.
///
/// It is a count of frames. It is a type of its own so that it cannot be passed where an
/// [`Alignment`] is wanted.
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
    /// No arrival: a node with no direct input wire.
    pub const ZERO: Self = Self(Samples::ZERO);

    /// The arrival of `frames` frames.
    #[must_use]
    pub const fn new(frames: Samples) -> Self {
        Self(frames)
    }

    /// The arrival in frames.
    #[must_use]
    pub const fn get(self) -> Samples {
        self.0
    }
}

/// What the renderer keeps about a node's time, and the output frame it gives.
///
/// - `block_start` is the frames the renderer has rendered before this block (`f`);
/// - `alignment` is the output alignment, the arrival every output is delayed to (`A`);
/// - `arrival` is the arrival of the node, the largest accumulated latency over its direct input
///   paths (`a(n)`).
///
/// The three are three types, so a swap of two does not compile. Beside them,
/// [`following`](Self::following) names where the output frames of the node's call in the block
/// before ended, which [`Io::output_follows_on`] compares with this block's.
///
/// ```
/// use tutti_graph_node::{Alignment, Arrival, OutputFrame};
/// use tutti_units::{Frame, Samples};
///
/// // A node that arrives 64 frames before the outputs are aligned comes out 64 frames later.
/// let output = OutputFrame::new(
///     Frame::new(1_000),
///     Alignment::new(Samples::new(256)),
///     Arrival::new(Samples::new(192)),
/// );
/// assert_eq!(output.frame(), Frame::new(1_064));
/// ```
///
/// An alignment where an arrival goes, and the other way round, is a type error:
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
    /// The facts `block_start` (`f`), `alignment` (`A`) and `arrival` (`a(n)`).
    #[must_use]
    pub const fn new(block_start: Frame, alignment: Alignment, arrival: Arrival) -> Self {
        Self {
            block_start,
            alignment,
            arrival,
            previous_end: None,
        }
    }

    /// The same facts for a call whose node was also called in the block before, with `end` the
    /// output frame after the last one of that call: its [`frame`](Self::frame) and its frames.
    /// `None`, as [`new`](Self::new) leaves it, when the node had no call in the block before: its
    /// first call, and the first after a skip.
    #[must_use]
    pub const fn following(self, end: Option<Frame>) -> Self {
        Self {
            previous_end: end,
            ..self
        }
    }

    /// The frame the block starts at, `f`.
    #[must_use]
    pub const fn block_start(self) -> Frame {
        self.block_start
    }

    /// The output frame: `(f + A)` less `a(n)`, saturating at frame 0.
    ///
    /// It is `f + (A - a(n))` while `a(n)` is no more than `f + A`. An output has `a(n) = A`, so its
    /// frame is `f`; a node with no input wire has `a(n) = 0`, so its frame is `f + A`. A node that
    /// arrives after the alignment comes out at `f - (a(n) - A)`, and at frame 0 until the render is
    /// that far in.
    #[must_use]
    pub const fn frame(self) -> Frame {
        let ahead = self
            .block_start
            .get()
            .saturating_add(self.alignment.get().get() as u64);
        Frame::new(ahead.saturating_sub(self.arrival.get().get() as u64))
    }
}

/// The ports of one call: the table every port index of the node is resolved through.
///
/// The renderer builds one per call from the buffers of the node's `NodeCall` op, an input and an output
/// for each port of the node's [`Declaration`](crate::Declaration), in the order of the declaration.
/// A position in a list is a port index. The views are the whole buffers; [`Io`] narrows each to the
/// block's frames when a node asks for it. After the call the renderer reads what the node reported:
/// the audio outputs it [marked silent](Self::audio_output_silent_flags) and whether it
/// [reported idle](Self::has_reported_idle).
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
    /// A table with no port.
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

    /// Appends the next audio input port, whose buffer is `buffer`, and whether the value it reads
    /// is silent this block. A silent input's `buffer` reads as exact zeros over the block: the
    /// renderer gives the shared silence buffer, never the memory of the value.
    ///
    /// # Errors
    ///
    /// [`TooManyPorts`] when the table already holds [`MAX_PORTS_PER_KIND`] audio inputs.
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

    /// Appends the next audio output port, whose buffer is `buffer`.
    ///
    /// # Errors
    ///
    /// [`TooManyPorts`] when the table already holds [`MAX_PORTS_PER_KIND`] audio outputs.
    pub fn push_audio_output(&mut self, buffer: PlanesMut<'b, F>) -> Result<(), TooManyPorts> {
        self.audio_outputs
            .try_push(buffer)
            .map_err(|_| too_many_ports(PortKind::AudioOutput))?;
        Ok(())
    }

    /// Appends the next event input port, whose events are `stored`: sorted, and each before the
    /// end of the block.
    ///
    /// # Errors
    ///
    /// [`TooManyPorts`] when the table already holds [`MAX_PORTS_PER_KIND`] event inputs.
    pub fn push_event_input(&mut self, stored: &'b [Timed<Ump>]) -> Result<(), TooManyPorts> {
        self.event_inputs
            .try_push(stored)
            .map_err(|_| too_many_ports(PortKind::EventInput))
    }

    /// Appends the next event output port: its `slots` and its `state`, whose count is zero on
    /// entry and whose rate the pushes are checked against.
    ///
    /// # Errors
    ///
    /// [`TooManyPorts`] when the table already holds [`MAX_PORTS_PER_KIND`] event outputs.
    pub fn push_event_output(
        &mut self,
        slots: &'b mut [Timed<Ump>],
        state: &'b mut EventPortState,
    ) -> Result<(), TooManyPorts> {
        self.event_outputs
            .try_push(EventPort { slots, state })
            .map_err(|_| too_many_ports(PortKind::EventOutput))
    }

    /// Appends the buffer of the next in-place audio port, and whether its input is silent this
    /// block. It holds the sum of the port's wires and is where the node leaves its output; a silent
    /// input's buffer is zero-filled over the block.
    ///
    /// # Errors
    ///
    /// [`TooManyPorts`] when the table already holds [`MAX_PORTS_PER_KIND`] in-place audio ports.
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

    /// Appends the next in-place event port: its `slots` and its `state`, whose count is that of the
    /// events of the port's wires stored in the slots, sorted, and whose rate is its input's plus the
    /// events it adds.
    /// The node leaves its output there. The events stored there count against the rate, once,
    /// when the first [`Io`] over this table is made, so the node's pushes are checked against what
    /// is left.
    ///
    /// # Errors
    ///
    /// [`TooManyPorts`] when the table already holds [`MAX_PORTS_PER_KIND`] in-place event ports.
    pub fn push_event_in_place(
        &mut self,
        slots: &'b mut [Timed<Ump>],
        state: &'b mut EventPortState,
    ) -> Result<(), TooManyPorts> {
        self.event_in_place
            .try_push(EventPort { slots, state })
            .map_err(|_| too_many_ports(PortKind::EventInPlace))
    }

    /// Whether the node marked each audio output silent during the call, in the order of the ports.
    /// A marked output was left unwritten and counts as written, as silence.
    pub fn audio_output_silent_flags(&self) -> impl ExactSizeIterator<Item = bool> + '_ {
        let flags = self.output_silent;
        (0..self.audio_outputs.len()).map(move |port| flags.get(port))
    }

    /// Lends the slots the node's [rest values](Io::rest_audio) go into: one for each channel of
    /// each audio output, in port order, then of each in-place audio port, in port order. Call it
    /// after the audio ports are pushed, with every slot `+0.0`, the rest of a channel the node
    /// does not name. A table with no slots keeps no rest value, so a caller that skips an idle node
    /// lends them.
    ///
    /// # Errors
    ///
    /// [`RestSlotsError`] when the number of slots is not the number of channels; the table is
    /// unchanged.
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

    /// Whether the node reported idle during the call.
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

/// One call's views of the block: the node's ports and its time.
///
/// A processor gets one in [`process`](crate::Processor::process) and keeps nothing from it past the
/// call. The renderer builds it with [`Io::new`]; a node author never does.
///
/// Every view has exactly the width of its port's channel map and [`frames`](Self::block_frames) frames. A
/// port index is looked up in the node's own [`PortViews`] and in nothing else, with one bounds compare
/// that is the same in every build: an index that is out of range panics, and the node's fuse turns
/// the panic into silence. An index that is in range names this node's own port at that position.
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
    /// The `Io` of a call over `views`, for a block of `frames` frames whose output frame is `output`.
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

    /// The block's length in frames, from one to the render's largest block.
    #[must_use]
    pub const fn block_frames(&self) -> Samples {
        self.frames
    }

    /// The output frame: the frame of the graph's outputs at which this block's first input frame
    /// comes out. It is the one frame `Io` gives;
    /// [`output_follows_on`](Self::output_follows_on) says whether it continues the last one.
    ///
    /// A node reads the session's published transport at this frame, stamps a meter or recorder
    /// reading with it, and places a scheduled event by it. It is the same for every node whose audio
    /// reaches the outputs together. For a node with no outputs of its own it is the frame at which its input
    /// comes out, whatever the node's own latency. The rate and render mode are in
    /// [`RenderConfig`](crate::RenderConfig); the block is never split for transport, loop or tempo.
    #[must_use]
    pub const fn output_frame(&self) -> Frame {
        self.frame
    }

    /// Whether this block's output frames follow on from the last block the node processed: the
    /// node was called in the block before this one, and [`output_frame`](Self::output_frame) is
    /// the frame after that call's last one. A node that reads something at its output frame (a
    /// clip, a metronome, a synced delay) starts afresh from that frame when it is `false`, and
    /// need not remember the frame it expected.
    ///
    /// It is `false`:
    ///
    /// - on the first call of a processor, which has no block before it;
    /// - on the first call after the node was [skipped](Self::report_idle);
    /// - on the first call after a committed latency change moved the node's output frame: a
    ///   change of the alignment or of the node's arrival. A commit that changes both by the same
    ///   count moves nothing, and nor does one that changes no latency, whatever else it edits;
    /// - while the output frame stays at 0, for a node that arrives after the alignment in the
    ///   first blocks of a render ([`OutputFrame::frame`]), and in the block that leaves 0 unless
    ///   it starts where the last one ended.
    ///
    /// It says nothing of the session's transport: a locate or a loop moves what a frame means,
    /// not the frame.
    #[must_use]
    pub const fn output_follows_on(&self) -> bool {
        self.follows_on
    }

    /// Whether audio input `port` is silent in this block: every sample reads as exact zero. A
    /// silent input's planes are the shared silence buffer, so a node that never asks computes what
    /// it would on zeros. A node that holds [`audio`](Self::audio) reads the same flag from
    /// [`AudioInputs::is_silent`].
    ///
    /// # Panics
    ///
    /// If `port` is out of range for this node.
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

    /// Whether the input of in-place audio port `port` is silent in this block: the buffer was
    /// zero-filled for the call.
    ///
    /// # Panics
    ///
    /// If `port` is out of range for this node.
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

    /// Marks audio output `port` silent for this block and leaves it unwritten: it counts as
    /// written, as exact zeros, and every reader sees the shared silence buffer, never the output's
    /// memory. A node marks an output only when every sample it would write is `+0.0`; one written
    /// after the mark is still read as silence.
    ///
    /// # Panics
    ///
    /// If `port` is out of range for this node.
    #[track_caller]
    pub fn silence_audio_output(&mut self, port: AudioOutput) {
        let _ = port_at(
            &self.views.audio_outputs,
            port.position(),
            PortKind::AudioOutput,
        );
        self.views.output_silent.set(port.position(), true);
    }

    /// Names, with [`report_idle`](Self::report_idle), the value `channel` of an audio output or
    /// in-place port rests at: from the next call on, every sample of it would be `value`, bit for
    /// bit. A channel not named rests at `+0.0`. A report lasts one call.
    ///
    /// A skipped node's outputs then read as these values, so a source of a constant, a gate that
    /// stays high or a pitch CV, need not be called. This block's samples are what the node writes:
    /// it may be the ramp that arrives at `value`. A node that only approaches a value reaches it
    /// exactly in its calls before it reports.
    ///
    /// # Panics
    ///
    /// If `port` is out of range for this node, or `channel` for the port.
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

    /// Reports, at the end of a call, that the node is idle: while every audio input stays
    /// silent, no event arrives at any event input, nothing the node reads outside its ports
    /// changes and no output frame it is waiting for has come, its outputs stay silent, or at the values it names with
    /// [`rest_audio`](Self::rest_audio), it gives no event and its state does not change.
    ///
    /// It is CLAP's `CLAP_PROCESS_SLEEP`. A report lasts one call, and the default is not idle.
    /// A node that waits for a frame it knows as it reports, the start of a clip say, answers
    /// `true` from [`wakes`](crate::Processor::wakes) in the block that reaches it.
    ///
    /// The renderer then skips the node, with its audio outputs silent or at their rest values and
    /// no event at any event output or in-place event port, until a block in which an audio input
    /// has sound, an event input has an event or the node's
    /// [`wakes`](crate::Processor::wakes) answers `true`. A skipped node is not called, so a node
    /// that keeps time resynchronizes from [`output_frame`](Self::output_frame) on its next call,
    /// in which [`output_follows_on`](Self::output_follows_on) is `false`.
    ///
    /// A skipped node's outputs do not read as the last block it wrote: a node keeping a non-zero
    /// output names its value with [`rest_audio`](Self::rest_audio) in the call that reports. Nor
    /// does a node that has an event left to give report idle: a skipped
    /// node gives none. A node may report idle in the call in which its sound ends or it gives its
    /// last event. A debug build of the renderer checks a report made over sound, and every report
    /// of a node with an event output or in-place event port: the block that would first skip the
    /// node calls it instead. A node that writes anything but its rest value into an audio output then, or
    /// pushes an event, is counted in its metrics and logged as an error, and its outputs are a
    /// skipped node's.
    ///
    /// Something that moves by itself (a ramp, a ring-out) is a change of state: a node reports idle
    /// only once it has ended, or where it can move it on in its next call by the frames it was
    /// skipped for. What the node reads outside its ports is compared in
    /// [`wakes`](crate::Processor::wakes), every cell it aims at against the value it last read; a
    /// node that reports idle and leaves `wakes` at its default hears no write while it is skipped.
    /// The wake is exact for a write that completes between two blocks, and a write that races a
    /// running block has no guarantee.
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

    /// Every audio input, with whether each is silent, and every audio output, for a node that
    /// visits several ports.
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

    /// The planes of the audio input `port`, one per channel, each [`block_frames`](Self::block_frames)
    /// long.
    ///
    /// It borrows the `Io` while the planes live, so a node that reads one port while it writes
    /// another takes both at once through [`audio_block`](Self::audio_block) or
    /// [`audio`](Self::audio).
    ///
    /// # Panics
    ///
    /// If `port` is out of range for this node.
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

    /// The planes of the audio output `port` to write, one per channel, each
    /// [`block_frames`](Self::block_frames) long.
    ///
    /// # Panics
    ///
    /// If `port` is out of range for this node.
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

    /// One input and one output as a [`Block`], for a node with one of each.
    ///
    /// # Panics
    ///
    /// If `input` or `output` is out of range for this node.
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

    /// The events at an event input port, sorted by offset, every offset before [`frames`](Self::block_frames).
    ///
    /// # Panics
    ///
    /// If `port` is out of range for this node.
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

    /// The write view of an event output port.
    ///
    /// A push is refused, and returned in the error, past the block, out of order, past the port's
    /// buffer or past the port's computed rate: that many events in any window of
    /// [`MaxBlock`](tutti_buffers::MaxBlock) frames. The port is empty on entry.
    ///
    /// # Panics
    ///
    /// If `port` is out of range for this node.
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

    /// The buffer of the in-place audio port `port`, cut to the block: on entry it holds the sum of
    /// the port's wires, and what the node leaves in it is the port's output.
    ///
    /// # Panics
    ///
    /// If the node has no such port: a port index comes from the node's own declaration, so this is
    /// a bug in the node, which the renderer's fuse catches.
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

    /// The events of the in-place event port `port`: on entry they are the events of the port's
    /// wires, merged in order, and what the node leaves is the port's output. The node edits them
    /// in place ([`EventWriter::values_mut`], [`EventWriter::retain`]) and may push the events its
    /// declaration lets it add; a push past the port's rate is refused.
    ///
    /// # Panics
    ///
    /// If the node has no such port, as [`audio_in_place`](Self::audio_in_place).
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

/// The audio inputs of one call, as [`Io::audio`] gives them.
#[derive(Debug, Clone, Copy)]
pub struct AudioInputs<'a, 'b, F: Float> {
    buffers: &'a [Planes<'b, F>],
    /// Whether each input is silent, as [`Io::audio_input_is_silent`] reads it.
    silent: PortFlags,
    frames: Samples,
}

impl<'b, F: Float> AudioInputs<'_, 'b, F> {
    /// The number of audio input ports.
    #[must_use]
    pub fn len(&self) -> usize {
        self.buffers.len()
    }

    /// Whether the node has no audio input port.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buffers.is_empty()
    }

    /// The input at `port`, as many channels as its map and as many frames as the block.
    ///
    /// # Panics
    ///
    /// If `port` is out of range for this node.
    #[must_use]
    #[track_caller]
    pub fn get(&self, port: AudioInput) -> Planes<'b, F> {
        narrow_planes(
            port_at(self.buffers, port.position(), PortKind::AudioInput),
            self.frames,
        )
    }

    /// Whether the input at `port` is silent in this block, as [`Io::audio_input_is_silent`]: its
    /// planes read as exact zeros.
    ///
    /// # Panics
    ///
    /// If `port` is out of range for this node.
    #[must_use]
    #[track_caller]
    pub fn is_silent(&self, port: AudioInput) -> bool {
        // The port's buffer bounds the index: a flag is read only for a port the node has.
        let _ = port_at(self.buffers, port.position(), PortKind::AudioInput);
        self.silent.get(port.position())
    }

    /// Every input in port order.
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

/// The audio outputs of one call, as [`Io::audio`] gives them.
#[derive(Debug)]
pub struct AudioOutputs<'a, 'b, F: Float> {
    buffers: &'a mut [PlanesMut<'b, F>],
    frames: Samples,
}

impl<'b, F: Float> AudioOutputs<'_, 'b, F> {
    /// The number of audio output ports.
    #[must_use]
    pub fn len(&self) -> usize {
        self.buffers.len()
    }

    /// Whether the node has no audio output port.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buffers.is_empty()
    }

    /// The output at `port`, as many channels as its map and as many frames as the block. Its
    /// contents on entry are unspecified.
    ///
    /// # Panics
    ///
    /// If `port` is out of range for this node.
    #[track_caller]
    pub fn get_mut(&mut self, port: AudioOutput) -> PlanesMut<'_, F> {
        narrow_planes_mut(
            port_at_mut(self.buffers, port.position(), PortKind::AudioOutput),
            self.frames,
        )
    }

    /// Every output in port order.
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

    /// The table lives on the audio thread's stack: with [`MAX_PORTS_PER_KIND`] ports of each kind it
    /// stays within 12 KiB.
    #[test]
    fn a_table_of_six_lists_of_buffers_is_not_larger_than_the_stack_budget() {
        let size = core::mem::size_of::<PortViews<'static, f64>>();
        assert!(size <= 6 * 2 * 1024, "{size}");
    }
}
