//! [`Io`], the views and the time of one call of [`Processor::process`](crate::Processor::process).

use crate::declaration::{MAX_PORTS, PortKind, TooManyPorts};
use crate::port::{AudioInput, AudioOutput, EventInput, EventOutput, PortIndex, index};
use arrayvec::ArrayVec;
use tutti_buffers::{Block, ChannelCount, Float, Planes, PlanesMut};
use tutti_events::{EventBuf, Events, EventsMut};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

/// A block of no frames was given to [`Io::new`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a block holds at least one frame")]
pub struct EmptyBlock;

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

/// The three facts the renderer keeps about a node's time, and the output frame they give.
///
/// - `block_start` is the frames the renderer has rendered before this block (`f`);
/// - `alignment` is the output alignment, the arrival every output is delayed to (`A`);
/// - `arrival` is the arrival of the node, the largest accumulated latency over its direct input
///   paths (`a(n)`).
///
/// The three are three types, so a swap of two does not compile.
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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputFrame {
    block_start: Frame,
    alignment: Alignment,
    arrival: Arrival,
}

impl OutputFrame {
    /// The facts `block_start` (`f`), `alignment` (`A`) and `arrival` (`a(n)`).
    #[must_use]
    pub const fn new(block_start: Frame, alignment: Alignment, arrival: Arrival) -> Self {
        Self {
            block_start,
            alignment,
            arrival,
        }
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
/// The renderer builds one per call from the runs of the node's `Process` op, an input and an output
/// for each port of the node's [`Declaration`](crate::Declaration), in the order of the declaration.
/// A position in a list is a port index. The views are the whole runs; [`Io`] narrows each to the
/// block's frames when a node asks for it.
#[derive(Debug)]
pub struct Views<'b, F: Float> {
    audio_inputs: ArrayVec<Planes<'b, F>, MAX_PORTS>,
    audio_outputs: ArrayVec<PlanesMut<'b, F>, MAX_PORTS>,
    event_inputs: ArrayVec<&'b EventBuf<Ump>, MAX_PORTS>,
    event_outputs: ArrayVec<&'b mut EventBuf<Ump>, MAX_PORTS>,
}

impl<'b, F: Float> Views<'b, F> {
    /// A table with no port.
    #[must_use]
    pub fn new() -> Self {
        Self {
            audio_inputs: ArrayVec::new(),
            audio_outputs: ArrayVec::new(),
            event_inputs: ArrayVec::new(),
            event_outputs: ArrayVec::new(),
        }
    }

    /// Appends the next audio input port, whose run is `run`.
    ///
    /// # Errors
    ///
    /// [`TooManyPorts`] when the table already holds [`MAX_PORTS`] audio inputs.
    pub fn push_audio_input(&mut self, run: Planes<'b, F>) -> Result<(), TooManyPorts> {
        self.audio_inputs
            .try_push(run)
            .map_err(|_| too_many(PortKind::AudioInput))
    }

    /// Appends the next audio output port, whose run is `run`.
    ///
    /// # Errors
    ///
    /// [`TooManyPorts`] when the table already holds [`MAX_PORTS`] audio outputs.
    pub fn push_audio_output(&mut self, run: PlanesMut<'b, F>) -> Result<(), TooManyPorts> {
        self.audio_outputs
            .try_push(run)
            .map_err(|_| too_many(PortKind::AudioOutput))
    }

    /// Appends the next event input port, whose run is `run`.
    ///
    /// # Errors
    ///
    /// [`TooManyPorts`] when the table already holds [`MAX_PORTS`] event inputs.
    pub fn push_event_input(&mut self, run: &'b EventBuf<Ump>) -> Result<(), TooManyPorts> {
        self.event_inputs
            .try_push(run)
            .map_err(|_| too_many(PortKind::EventInput))
    }

    /// Appends the next event output port, whose run is `run`.
    ///
    /// # Errors
    ///
    /// [`TooManyPorts`] when the table already holds [`MAX_PORTS`] event outputs.
    pub fn push_event_output(&mut self, run: &'b mut EventBuf<Ump>) -> Result<(), TooManyPorts> {
        self.event_outputs
            .try_push(run)
            .map_err(|_| too_many(PortKind::EventOutput))
    }
}

impl<F: Float> Default for Views<'_, F> {
    fn default() -> Self {
        Self::new()
    }
}

fn too_many(kind: PortKind) -> TooManyPorts {
    TooManyPorts {
        kind,
        count: MAX_PORTS + 1,
    }
}

/// The entry of `table` at `port`, or a panic that names the port.
///
/// The one check of a port index, a bounds compare against the node's own table, is the same in
/// every build. A node's fuse turns the panic into silence.
#[track_caller]
fn entry<T>(table: &[T], port: usize, kind: PortKind) -> &T {
    match table.get(port) {
        Some(entry) => entry,
        None => out_of_range(port, table.len(), kind),
    }
}

/// [`entry`], writable.
#[track_caller]
fn entry_mut<T>(table: &mut [T], port: usize, kind: PortKind) -> &mut T {
    let len = table.len();
    match table.get_mut(port) {
        Some(entry) => entry,
        None => out_of_range(port, len, kind),
    }
}

#[cold]
#[track_caller]
fn out_of_range(port: usize, len: usize, kind: PortKind) -> ! {
    panic!("{kind} port {port} is out of range: the node has {len}")
}

/// `planes` narrowed to the first `frames` frames.
fn read<'b, F: Float>(planes: &Planes<'b, F>, frames: Samples) -> Planes<'b, F> {
    if planes.channels() == ChannelCount::EMPTY {
        return Planes::default();
    }
    planes.slice(..frames.get())
}

/// `planes` narrowed to the first `frames` frames.
fn write<'p, F: Float>(planes: &'p mut PlanesMut<'_, F>, frames: Samples) -> PlanesMut<'p, F> {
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
/// Every view has exactly the width of its port's channel map and [`frames`](Self::frames) frames. A
/// port index is looked up in the node's own [`Views`] and in nothing else, with one bounds compare
/// that is the same in every build: an index that is out of range panics, and the node's fuse turns
/// the panic into silence. An index that is in range names this node's own port at that position.
#[derive(Debug)]
pub struct Io<'a, 'b, F: Float> {
    views: &'a mut Views<'b, F>,
    frames: Samples,
    frame: Frame,
}

impl<'a, 'b, F: Float> Io<'a, 'b, F> {
    /// The `Io` of a call over `views`, for a block of `frames` frames whose output frame is `output`.
    ///
    /// The renderer's constructor. `frames` is at most the length of every run in `views`.
    ///
    /// # Errors
    ///
    /// [`EmptyBlock`] when `frames` is zero: a processor is never called with no frames.
    pub fn new(
        views: &'a mut Views<'b, F>,
        frames: Samples,
        output: OutputFrame,
    ) -> Result<Self, EmptyBlock> {
        if frames.is_zero() {
            return Err(EmptyBlock);
        }
        Ok(Self {
            views,
            frames,
            frame: output.frame(),
        })
    }

    /// The block's length in frames, from one to the render's largest block.
    #[must_use]
    pub const fn frames(&self) -> Samples {
        self.frames
    }

    /// The output frame: the frame of the graph's outputs at which this block's first input frame
    /// comes out. It is the one fact of time `Io` gives.
    ///
    /// A node reads the session's published transport at this frame, stamps a meter or recorder
    /// reading with it, and places a scheduled event by it. It is the same for every node whose audio
    /// reaches the outputs together. For a node with no outputs of its own it is the frame at which its input
    /// comes out, whatever the node's own latency. The rate and render mode are in
    /// [`RenderConfig`](crate::RenderConfig); the block is never split for transport, loop or tempo.
    #[must_use]
    pub const fn frame(&self) -> Frame {
        self.frame
    }

    /// Every audio input and every audio output, for a node that visits several ports.
    pub fn audio(&mut self) -> (Inputs<'_, 'b, F>, Outputs<'_, 'b, F>) {
        let frames = self.frames;
        let Views {
            audio_inputs,
            audio_outputs,
            ..
        } = &mut *self.views;
        (
            Inputs {
                runs: audio_inputs,
                frames,
            },
            Outputs {
                runs: audio_outputs,
                frames,
            },
        )
    }

    /// One input and one output as a [`Block`], for a node with one of each.
    ///
    /// # Panics
    ///
    /// If `input` or `output` is out of range for this node.
    #[track_caller]
    pub fn block(&mut self, input: AudioInput, output: AudioOutput) -> Block<'_, F> {
        let frames = self.frames;
        let input = read(
            entry(
                &self.views.audio_inputs,
                input.position(),
                PortKind::AudioInput,
            ),
            frames,
        );
        let output = write(
            entry_mut(
                &mut self.views.audio_outputs,
                output.position(),
                PortKind::AudioOutput,
            ),
            frames,
        );
        Block::new(input, output).expect("the views of one call have the call's frame count")
    }

    /// The events at an event input port, sorted by offset, every offset before [`frames`](Self::frames).
    ///
    /// # Panics
    ///
    /// If `port` is out of range for this node.
    #[must_use]
    #[track_caller]
    pub fn event_input(&self, port: EventInput) -> Events<'_, Ump> {
        entry(
            &self.views.event_inputs,
            port.position(),
            PortKind::EventInput,
        )
        .events(self.frames)
    }

    /// The write view of an event output port.
    ///
    /// A push is refused, and returned in the error, past the block, out of order or past the port's
    /// capacity. The port is empty on entry.
    ///
    /// # Panics
    ///
    /// If `port` is out of range for this node.
    #[track_caller]
    pub fn event_output(&mut self, port: EventOutput) -> EventsMut<'_, Ump> {
        let frames = self.frames;
        entry_mut(
            &mut self.views.event_outputs,
            port.position(),
            PortKind::EventOutput,
        )
        .events_mut(frames)
    }
}

/// The audio inputs of one call, as [`Io::audio`] gives them.
#[derive(Debug)]
pub struct Inputs<'a, 'b, F: Float> {
    runs: &'a [Planes<'b, F>],
    frames: Samples,
}

impl<'b, F: Float> Inputs<'_, 'b, F> {
    /// The number of audio input ports.
    #[must_use]
    pub fn len(&self) -> usize {
        self.runs.len()
    }

    /// Whether the node has no audio input port.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    /// The input at `port`, as many channels as its map and as many frames as the block.
    ///
    /// # Panics
    ///
    /// If `port` is out of range for this node.
    #[must_use]
    #[track_caller]
    pub fn get(&self, port: AudioInput) -> Planes<'b, F> {
        read(
            entry(self.runs, port.position(), PortKind::AudioInput),
            self.frames,
        )
    }

    /// Every input in port order.
    #[must_use]
    pub fn iter(&self) -> InputsIter<'_, 'b, F> {
        InputsIter {
            runs: self.runs.iter().zip(0..u8::MAX),
            frames: self.frames,
        }
    }
}

impl<'a, 'b, F: Float> IntoIterator for &Inputs<'a, 'b, F> {
    type Item = (AudioInput, Planes<'b, F>);
    type IntoIter = InputsIter<'a, 'b, F>;

    fn into_iter(self) -> Self::IntoIter {
        InputsIter {
            runs: self.runs.iter().zip(0..u8::MAX),
            frames: self.frames,
        }
    }
}

/// The audio inputs of one call in port order, as [`Inputs::iter`] gives them.
#[derive(Clone, Debug)]
pub struct InputsIter<'a, 'b, F: Float> {
    runs: core::iter::Zip<core::slice::Iter<'a, Planes<'b, F>>, core::ops::Range<u8>>,
    frames: Samples,
}

impl<'b, F: Float> Iterator for InputsIter<'_, 'b, F> {
    type Item = (AudioInput, Planes<'b, F>);

    fn next(&mut self) -> Option<Self::Item> {
        let (run, position) = self.runs.next()?;
        Some((index(position), read(run, self.frames)))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.runs.size_hint()
    }
}

impl<F: Float> ExactSizeIterator for InputsIter<'_, '_, F> {}

/// The audio outputs of one call, as [`Io::audio`] gives them.
#[derive(Debug)]
pub struct Outputs<'a, 'b, F: Float> {
    runs: &'a mut [PlanesMut<'b, F>],
    frames: Samples,
}

impl<'b, F: Float> Outputs<'_, 'b, F> {
    /// The number of audio output ports.
    #[must_use]
    pub fn len(&self) -> usize {
        self.runs.len()
    }

    /// Whether the node has no audio output port.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    /// The output at `port`, as many channels as its map and as many frames as the block. Its
    /// contents on entry are unspecified.
    ///
    /// # Panics
    ///
    /// If `port` is out of range for this node.
    #[track_caller]
    pub fn get_mut(&mut self, port: AudioOutput) -> PlanesMut<'_, F> {
        write(
            entry_mut(self.runs, port.position(), PortKind::AudioOutput),
            self.frames,
        )
    }

    /// Every output in port order.
    #[must_use]
    pub fn iter_mut(&mut self) -> OutputsIter<'_, 'b, F> {
        OutputsIter {
            runs: self.runs.iter_mut().zip(0..u8::MAX),
            frames: self.frames,
        }
    }
}

impl<'s, 'b, F: Float> IntoIterator for &'s mut Outputs<'_, 'b, F> {
    type Item = (AudioOutput, PlanesMut<'s, F>);
    type IntoIter = OutputsIter<'s, 'b, F>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

/// The audio outputs of one call in port order, as [`Outputs::iter_mut`] gives them.
#[derive(Debug)]
pub struct OutputsIter<'s, 'b, F: Float> {
    runs: core::iter::Zip<core::slice::IterMut<'s, PlanesMut<'b, F>>, core::ops::Range<u8>>,
    frames: Samples,
}

impl<'s, F: Float> Iterator for OutputsIter<'s, '_, F> {
    type Item = (AudioOutput, PlanesMut<'s, F>);

    fn next(&mut self) -> Option<Self::Item> {
        let (run, position) = self.runs.next()?;
        Some((index(position), write(run, self.frames)))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.runs.size_hint()
    }
}

impl<F: Float> ExactSizeIterator for OutputsIter<'_, '_, F> {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_of_four_runs_is_not_larger_than_the_stack_budget() {
        let size = core::mem::size_of::<Views<'static, f64>>();
        assert!(size <= 8 * 1024, "{size}");
    }
}
