//! A rig that runs a node the way the renderer does, for the tests of a node and of the crates above.
//!
//! [`NodeRig`] owns the buffers of one node's ports. Each [`run`](NodeRig::run) fills every audio output with
//! NaN, empties every event output, builds the node's [`PortViews`] and [`Io`] and calls `process` under
//! a [`Fuse`]; a panic silences the outputs and counts one fault, and the node
//! is skipped from then on. It is built on the public API of this crate only.
//!
//! A test marks an audio input or an in-place port silent for the next call
//! ([`silence_audio_input`](NodeRig::silence_audio_input), [`silence_audio_in_place`](NodeRig::silence_audio_in_place)):
//! the rig zeroes its buffer and the node reads it as silent through [`Io`]. With
//! [`honour_idle`](NodeRig::honour_idle) on, a call is skipped as the renderer skips a call: the node
//! reported idle in its last call, every audio input and in-place port is marked silent, no event
//! arrives and the node's [`wakes`](Processor::wakes) answers `false`. A skipped node gets no call to
//! `process`, leaves its outputs silent and is reported by [`is_skipped`](NodeRig::is_skipped). With it
//! off the node is called every block.
//!
//! The NaN fill is the oracle of the rule that a node writes every sample of every audio output:
//! with finite inputs, [`has_finite_outputs`](NodeRig::has_finite_outputs) is false after a call that skipped one.
//! An output the node marked silent with [`Io::silence_audio_output`] counts as written, as in the
//! renderer, where a reader of a silent value reads zeros: the rig zeroes it after the call. R79's
//! rule holds for every output not marked.
//!
//! ```
//! use tutti_buffers::{ChannelMap, Float};
//! use tutti_graph_node::testing::NodeRig;
//! use tutti_graph_node::{Alignment, Arrival, Declaration, Io, OutputFrame, Processor, RenderConfig, RenderMode};
//! use tutti_buffers::MaxBlock;
//! use tutti_units::{Frame, Latency, SampleRate, Samples};
//!
//! struct Ones;
//! impl<F: Float> Processor<F> for Ones {
//!     fn process(&mut self, io: &mut Io<'_, '_, F>) {
//!         let (_, mut outputs) = io.audio();
//!         for (_, mut out) in outputs.iter_mut() {
//!             out.iter_mut().for_each(|plane| plane.fill(F::from_design(1.0)));
//!         }
//!     }
//! }
//!
//! let config = RenderConfig::new(
//!     SampleRate::HZ_48000,
//!     MaxBlock::new(Samples::new(64)).unwrap(),
//!     RenderMode::Realtime,
//! );
//! let mut declaration = Declaration::new();
//! let out = declaration.audio_output(ChannelMap::MONO);
//! let mut rig = NodeRig::<f32>::new(declaration, Box::new(Ones), config)?;
//! rig.run(Samples::new(8), OutputFrame::new(Frame::ZERO, Alignment::new(Samples::ZERO), Arrival::new(Samples::ZERO)))?;
//! assert_eq!(rig.audio_output(out).plane(0), &[1.0; 8]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use crate::MAX_PORTS_PER_KIND;
use crate::{
    AudioInPlace, AudioInput, AudioOutput, Declaration, DeclarationError, EventInPlace, EventInput,
    EventOutput, EventPortState, EventSource, FixedRate, Io, IoError, Node, OutputFrame, PortIndex,
    PortViews, PrepareContext, PrepareError, Processor, Rate, RateLimiter, RenderConfig,
};
use arc_lend::Collector;
use arrayvec::ArrayVec;
use tutti_buffers::{ChannelCount, Float, Planes, PlanesBuf, PlanesMut};
use tutti_events::{Events, EventsMut, Timed};
use tutti_rt_panic::{Fuse, Fused, Payload};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

/// Prepares `node` for `config` outside a graph, and returns what [`Node::prepare`] returns: for a
/// test that reads a node's [`Declaration`] or its refusal. A test that runs the processor takes a
/// [`NodeRig`].
///
/// The cells the node names go to a collector that is dropped before this returns, so none is
/// reclaimed: an old value of one is freed by the cell's next publish. The declaration is not
/// checked ([`Declaration::check`]); [`NodeRig::prepare`] checks it.
///
/// # Errors
///
/// The node's [`PrepareError`].
///
/// ```
/// use tutti_graph_node::testing::prepare_alone;
/// use tutti_graph_node::{Declaration, Io, Node, PrepareContext, PrepareError, Processor, RenderConfig};
///
/// struct Idle;
/// impl Processor<f32> for Idle {
///     fn process(&mut self, _: &mut Io<'_, '_, f32>) {}
/// }
/// impl Node<f32> for Idle {
///     fn prepare(
///         &mut self,
///         _: &mut PrepareContext<'_>,
///     ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
///         Ok((Declaration::new(), Box::new(Idle)))
///     }
/// }
///
/// let (declaration, _processor) = prepare_alone(&mut Idle, &RenderConfig::default())?;
/// assert!(declaration.audio_outputs().is_empty());
/// # Ok::<(), PrepareError>(())
/// ```
pub fn prepare_alone<F: Float>(
    node: &mut (impl Node<F> + ?Sized),
    config: &RenderConfig,
) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
    let mut collector = Collector::new();
    node.prepare(&mut PrepareContext::new(config, &mut collector))
}

/// The events of one event port of a [`NodeRig`]: slots of a fixed count and the number of events
/// stored in them, as the renderer keeps an event value.
#[derive(Clone, Debug)]
pub struct EventSlots {
    slots: Box<[Timed<Ump>]>,
    len: usize,
}

impl EventSlots {
    /// Room for `capacity` events, none stored.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            slots: vec![
                Timed {
                    offset: Samples::ZERO,
                    value: Ump::default(),
                };
                capacity
            ]
            .into_boxed_slice(),
            len: 0,
        }
    }

    /// The number of events stored.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether no event is stored.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Removes every event.
    pub fn clear(&mut self) {
        self.len = 0;
    }

    /// The events stored, in a block of `frames` frames.
    ///
    /// # Panics
    ///
    /// If an event is at or past `frames`.
    #[must_use]
    pub fn events(&self, frames: Samples) -> Events<'_, Ump> {
        Events::new(self.stored(), frames).expect("the events are inside the block")
    }

    /// The events stored, to add to in a block of `frames` frames.
    ///
    /// # Panics
    ///
    /// If an event is at or past `frames`.
    pub fn events_mut(&mut self, frames: Samples) -> EventsMut<'_, Ump> {
        EventsMut::new(&mut self.slots, &mut self.len, frames)
            .expect("the events are inside the block")
    }

    fn stored(&self) -> &[Timed<Ump>] {
        self.slots.get(..self.len).unwrap_or(&self.slots)
    }
}

/// The buffer of an audio input or in-place port, and the mark for the next call.
struct AudioFeed<F: Float> {
    buffer: PlanesBuf<F>,
    /// Whether the next call sees the port as silent.
    silent_next: bool,
}

/// The events of an event output or in-place port, and the port's rate kept across blocks.
struct EventOut {
    events: EventSlots,
    state: EventPortState,
}

/// One node and the buffers of its ports, run block by block as the renderer runs it.
pub struct NodeRig<F: Float> {
    declaration: Declaration,
    config: RenderConfig,
    processor: Box<dyn Processor<F>>,
    audio_inputs: Vec<AudioFeed<F>>,
    audio_outputs: Vec<PlanesBuf<F>>,
    audio_in_place: Vec<AudioFeed<F>>,
    event_inputs: Vec<EventSlots>,
    event_outputs: Vec<EventOut>,
    event_in_place: Vec<EventOut>,
    /// The rest value of each channel the last call named, `+0.0` for the rest.
    rest: Vec<F>,
    /// Whether the last call marked each audio output silent, and whether it reported idle.
    marked_silent: ArrayVec<bool, MAX_PORTS_PER_KIND>,
    idle: bool,
    /// The output frame after the last one of the last call, or `None` before the first call and
    /// after a skip.
    next_frame: Option<Frame>,
    honour_idle: bool,
    skipped: bool,
    fuse: Fuse,
    panic_payload: Option<Payload>,
    /// The frames of the last block: the part of each buffer a call wrote.
    last_block_frames: Samples,
}

impl<F: Float> std::fmt::Debug for NodeRig<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeRig")
            .field("declaration", &self.declaration)
            .field("fused", &self.panic_payload.is_some())
            .finish_non_exhaustive()
    }
}

/// The slots of an event buffer of rate `rate`. A rate too large for memory cannot be allocated, so it
/// is cut to what `usize` counts; the allocation then fails as any too-large one does.
fn slot_count(rate: Rate) -> usize {
    usize::try_from(rate.get()).unwrap_or(usize::MAX)
}

/// A buffer of `channels` channels and `frames` frames of silence; a buffer with no channel holds no frame.
fn silent_buffer<F: Float>(channels: ChannelCount, frames: Samples) -> PlanesBuf<F> {
    if channels == ChannelCount::EMPTY {
        PlanesBuf::new(channels)
    } else {
        PlanesBuf::zero(channels, frames)
    }
}

impl<F: Float> NodeRig<F> {
    /// A rig over `processor`, with a buffer for each port of `declaration`, each as long as
    /// `config`'s largest block. Input audio starts as silence and event inputs start empty.
    ///
    /// An event input and the input side of an in-place event port hold one event per frame of the
    /// largest block, and an event output holds its rate with every input at that rate.
    ///
    /// # Errors
    ///
    /// [`DeclarationError`] when `declaration` fails [`Declaration::check`]; no buffer is built
    /// and `processor` is dropped unrun.
    ///
    /// # Panics
    ///
    /// If an event port's rate is more than memory gives.
    pub fn new(
        declaration: Declaration,
        processor: Box<dyn Processor<F>>,
        config: RenderConfig,
    ) -> Result<Self, DeclarationError> {
        declaration.check()?;
        let longest = config.max_block().samples();
        let feed = |channels| AudioFeed {
            buffer: silent_buffer(channels, longest),
            silent_next: false,
        };
        let audio_inputs = declaration
            .audio_inputs()
            .iter()
            .map(|(_, map)| feed(map.channels()))
            .collect();
        let audio_outputs = declaration
            .audio_outputs()
            .iter()
            .map(|(_, map)| silent_buffer(map.channels(), longest))
            .collect();
        let audio_in_place = declaration
            .audio_in_places()
            .iter()
            .map(|(_, map)| feed(map.channels()))
            .collect();
        let input_rate = Rate::new(longest.get() as u64);
        let event_inputs = declaration
            .event_inputs()
            .iter()
            .map(|_| EventSlots::with_capacity(slot_count(input_rate)))
            .collect();
        let releases = declaration.final_call().map_or(Rate::ZERO, Rate::from);
        let event_out = |source: EventSource| {
            let rate = declaration
                .event_rate(source, |_| input_rate)
                .unwrap_or(Rate::ZERO);
            let room = rate.saturating_add(releases);
            EventOut {
                events: EventSlots::with_capacity(slot_count(room)),
                state: EventPortState::new(
                    RateLimiter::with_capacity(rate, room, config.max_block())
                        .expect("a test's event rate fits memory"),
                ),
            }
        };
        let event_outputs = declaration
            .event_outputs()
            .iter()
            .map(|(port, _)| event_out(EventSource::Output(port)))
            .collect();
        let event_in_place = declaration
            .event_in_places()
            .iter()
            .map(|(port, _)| event_out(EventSource::InPlace(port)))
            .collect();
        let outputs = declaration.audio_outputs().iter().map(|(_, map)| map);
        let in_place = declaration.audio_in_places().iter().map(|(_, map)| map);
        let outputs = outputs.map(|map| map.channels().count());
        let channels =
            outputs.sum::<usize>() + in_place.map(|map| map.channels().count()).sum::<usize>();
        Ok(Self {
            rest: vec![F::SILENCE; channels],
            config,
            processor,
            audio_inputs,
            audio_outputs,
            audio_in_place,
            event_inputs,
            event_outputs,
            event_in_place,
            marked_silent: ArrayVec::new(),
            idle: false,
            next_frame: None,
            honour_idle: false,
            skipped: false,
            fuse: Fuse::new(),
            panic_payload: None,
            last_block_frames: longest,
            declaration,
        })
    }

    /// A rig over what `node` prepares for `config`. The rig reclaims no cell the node names: an
    /// old value of one is freed by the cell's next publish.
    ///
    /// # Errors
    ///
    /// The node's [`PrepareError`], which is [`PrepareError::Declaration`] when its declaration
    /// fails [`Declaration::check`].
    pub fn prepare(node: &mut impl Node<F>, config: RenderConfig) -> Result<Self, PrepareError> {
        let (declaration, processor) = prepare_alone(node, &config)?;
        Ok(Self::new(declaration, processor, config)?)
    }

    /// The node's declaration.
    #[must_use]
    pub fn declaration(&self) -> &Declaration {
        &self.declaration
    }

    /// The config the node was prepared with.
    #[must_use]
    pub fn config(&self) -> &RenderConfig {
        &self.config
    }

    /// The whole buffer of audio input `port`, to fill before a [`run`](Self::run).
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration.
    pub fn audio_input_mut(&mut self, port: AudioInput) -> PlanesMut<'_, F> {
        self.audio_inputs[port.position()].buffer.as_planes_mut()
    }

    /// Marks audio input `port` silent for the next [`run`](Self::run) call, which zeroes its buffer: the
    /// node reads zeros and [`Io::audio_input_is_silent`] is true, as for a silent value in the
    /// renderer. The mark ends with that call.
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration.
    pub fn silence_audio_input(&mut self, port: AudioInput) {
        self.audio_inputs[port.position()].silent_next = true;
    }

    /// Marks in-place audio port `port` silent for the next [`run`](Self::run) call, which zeroes its
    /// buffer: [`Io::audio_in_place_is_silent`] is true and the node finds zeros in it. The mark ends
    /// with that call.
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration.
    pub fn silence_audio_in_place(&mut self, port: AudioInPlace) {
        self.audio_in_place[port.position()].silent_next = true;
    }

    /// Whether [`run`](Self::run) skips the node as the renderer does, when the node's last call
    /// reported idle, every audio input and in-place port is marked silent, no event input or
    /// in-place event port holds an event and the node's [`wakes`](Processor::wakes), asked only
    /// then, answers `false`. Off when the rig is made: the node is called every block and never
    /// asked.
    pub const fn honour_idle(&mut self, honour: bool) {
        self.honour_idle = honour;
    }

    /// Whether the last [`run`](Self::run) skipped the node: it was not called, its outputs and
    /// in-place ports are silent, its event ports are empty and [`audio_output_is_silent`](Self::audio_output_is_silent)
    /// is true for every output.
    #[must_use]
    pub const fn is_skipped(&self) -> bool {
        self.skipped
    }

    /// The events at event input `port`, to fill before a [`run`](Self::run) through
    /// [`EventSlots::events_mut`].
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration.
    pub fn event_input_mut(&mut self, port: EventInput) -> &mut EventSlots {
        &mut self.event_inputs[port.position()]
    }

    /// The whole buffer of in-place audio port `port`: fill it before a [`run`](Self::run), and read
    /// what the call left in it after.
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration.
    pub fn audio_in_place(&mut self, port: AudioInPlace) -> PlanesMut<'_, F> {
        self.audio_in_place[port.position()].buffer.as_planes_mut()
    }

    /// The events of in-place event port `port`: fill them before a [`run`](Self::run), and read
    /// what the call left after.
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration.
    pub fn event_in_place(&mut self, port: EventInPlace) -> &mut EventSlots {
        &mut self.event_in_place[port.position()].events
    }

    /// Audio output `port` over the frames of the last block, as the call left it.
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration.
    #[must_use]
    pub fn audio_output(&self, port: AudioOutput) -> Planes<'_, F> {
        let buffer = self.audio_outputs[port.position()].as_planes();
        if buffer.channels() == ChannelCount::EMPTY {
            return buffer;
        }
        buffer.slice(..self.last_block_frames.get())
    }

    /// The events at event output `port`, as the last call left them.
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration.
    #[must_use]
    pub fn event_output(&self, port: EventOutput) -> &EventSlots {
        &self.event_outputs[port.position()].events
    }

    /// Whether the last call marked audio output `port` silent.
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration, or no call has run.
    #[must_use]
    pub fn audio_output_is_silent(&self, port: AudioOutput) -> bool {
        self.marked_silent[port.position()]
    }

    /// Whether the last call reported idle.
    #[must_use]
    pub const fn has_reported_idle(&self) -> bool {
        self.idle
    }

    /// The events every event port of the node refused past its rate since the rig was made.
    #[must_use]
    pub fn refused_events(&self) -> u64 {
        self.event_outputs
            .iter()
            .chain(&self.event_in_place)
            .map(|port| port.state.limiter().refused_count())
            .sum()
    }

    /// Calls the node once for a block of `frames` frames output as `output` says.
    ///
    /// The calls of this rig are taken as those of consecutive blocks, so
    /// [`Io::output_follows_on`] reads as the renderer gives it: `true` when `output` starts where
    /// the last call's output frames ended, `false` on the first call and after a skip. What
    /// [`OutputFrame::following`] set on `output` is replaced.
    ///
    /// Before the call every audio output holds NaN and every event output is empty. A panic in the
    /// node blows the fuse, silences every output of this call and counts one fault; a node that is
    /// already fused is not called and its outputs are silent.
    ///
    /// # Errors
    ///
    /// [`RunError::BlockTooLong`] when `frames` is longer than the config's largest block, and
    /// [`RunError::Io`] with the [`IoError`] of [`Io::new`], such as [`IoError::EmptyBlock`] when
    /// `frames` is zero. A refused call changes nothing: the outputs, the events and the last block's
    /// length are as the call before left them.
    ///
    /// # Panics
    ///
    /// Never: a declaration holds at most [`MAX_PORTS_PER_KIND`] ports
    /// of a kind, which is what the view table holds.
    pub fn run(&mut self, frames: Samples, output: OutputFrame) -> Result<(), RunError> {
        self.call(frames, output, false)
    }

    /// Makes the node's [final call](Processor::end) for a block of `frames` frames output as
    /// `output` says, as the renderer makes it: the node is called although it reported idle, and
    /// each event port takes the releases of
    /// [`Declaration::set_final_call`](crate::Declaration::set_final_call) on top of its rate.
    ///
    /// The renderer makes it only for a node that asked for it; the rig makes it for any node, with
    /// no releases for one that did not.
    ///
    /// # Errors
    ///
    /// As [`run`](Self::run).
    ///
    /// # Panics
    ///
    /// As [`run`](Self::run).
    pub fn end(&mut self, frames: Samples, output: OutputFrame) -> Result<(), RunError> {
        let releases = self.declaration.final_call().unwrap_or(FixedRate::ZERO);
        self.set_releases(releases);
        let called = self.call(frames, output, true);
        self.set_releases(FixedRate::ZERO);
        called
    }

    fn set_releases(&mut self, releases: FixedRate) {
        for port in self
            .event_outputs
            .iter_mut()
            .chain(&mut self.event_in_place)
        {
            port.state.limiter_mut().set_releases(releases);
        }
    }

    /// A call of `process`, or of `end` when `ending`.
    fn call(&mut self, frames: Samples, output: OutputFrame, ending: bool) -> Result<(), RunError> {
        if frames.is_zero() {
            return Err(IoError::EmptyBlock.into());
        }
        let max = self.config.max_block().samples();
        if frames > max {
            return Err(RunError::BlockTooLong {
                frames: frames.get(),
                max: max.get(),
            });
        }
        self.last_block_frames = frames;
        for feed in self
            .audio_inputs
            .iter_mut()
            .chain(&mut self.audio_in_place)
            .filter(|feed| feed.silent_next && feed.buffer.channels() != ChannelCount::EMPTY)
        {
            feed.buffer.as_planes_mut().silence();
        }
        self.skipped = !ending
            && self.honour_idle
            && self.idle
            && self
                .audio_inputs
                .iter()
                .chain(&self.audio_in_place)
                .all(|feed| feed.silent_next)
            && self.event_inputs.iter().all(EventSlots::is_empty)
            && self
                .event_in_place
                .iter()
                .all(|port| port.events.is_empty())
            && !self.ask_wakes(output.frame(), frames);
        if self.skipped {
            self.next_frame = None;
            // The marks end with this call.
            for feed in self.audio_inputs.iter_mut().chain(&mut self.audio_in_place) {
                feed.silent_next = false;
            }
            self.marked_silent = self.fill_rest();
            return Ok(());
        }
        for out in &mut self.audio_outputs {
            let nan = F::from_design(f64::NAN);
            out.as_planes_mut()
                .iter_mut()
                .for_each(|plane| plane.fill(nan));
        }
        for port in &mut self.event_outputs {
            port.events.clear();
        }
        let Self {
            processor,
            audio_inputs,
            audio_outputs,
            audio_in_place,
            event_inputs,
            event_outputs,
            event_in_place,
            fuse,
            rest,
            ..
        } = self;
        let mut views = PortViews::new();
        for feed in audio_inputs.iter_mut() {
            // Taking the mark ends it with this call.
            let silent = std::mem::take(&mut feed.silent_next);
            views
                .push_audio_input(feed.buffer.as_planes(), silent)
                .expect("the declaration bounds the ports");
        }
        for buffer in audio_outputs.iter_mut() {
            views
                .push_audio_output(buffer.as_planes_mut())
                .expect("the declaration bounds the ports");
        }
        for buffer in event_inputs.iter() {
            views
                .push_event_input(buffer.stored())
                .expect("the declaration bounds the ports");
        }
        for EventOut { events, state } in event_outputs.iter_mut() {
            state.set_len(events.len);
            views
                .push_event_output(&mut events.slots, state)
                .expect("the declaration bounds the ports");
        }
        for feed in audio_in_place.iter_mut() {
            let silent = std::mem::take(&mut feed.silent_next);
            views
                .push_audio_in_place(feed.buffer.as_planes_mut(), silent)
                .expect("the declaration bounds the ports");
        }
        for EventOut { events, state } in event_in_place.iter_mut() {
            state.set_len(events.len);
            views
                .push_event_in_place(&mut events.slots, state)
                .expect("the declaration bounds the ports");
        }
        rest.fill(F::SILENCE);
        views
            .set_rest_slots(rest)
            .expect("the rig has a slot for each channel");
        let output = output.following(self.next_frame);
        let mut io = Io::new(&mut views, frames, output)?;
        self.next_frame = Some(output.frame() + frames);
        let ran = fuse.run(|| {
            if ending {
                processor.end(&mut io);
            } else {
                processor.process(&mut io);
            }
        });
        // A table of at most `MAX_PORTS_PER_KIND`, so a call allocates nothing.
        let marked_silent: ArrayVec<bool, MAX_PORTS_PER_KIND> =
            views.audio_output_silent_flags().collect();
        let idle = views.has_reported_idle();
        drop(views);
        for port in self
            .event_outputs
            .iter_mut()
            .chain(&mut self.event_in_place)
        {
            port.events.len = port.state.len();
        }
        for (out, _) in self
            .audio_outputs
            .iter_mut()
            .zip(&marked_silent)
            .filter(|(out, silent)| **silent && out.channels() != ChannelCount::EMPTY)
        {
            out.as_planes_mut().silence();
        }
        self.marked_silent = marked_silent;
        self.idle = idle && !ending;
        match ran {
            Fused::Ran(()) => {}
            Fused::Panicked(payload) | Fused::AlsoPanicked(payload) => {
                self.panic_payload = Some(payload);
                self.silence();
            }
            Fused::Skipped => self.silence(),
        }
        Ok(())
    }

    /// Asks the node whether it wakes, under its fuse. A panic fuses the node and counts as a
    /// wake, so the call is not skipped and, the fuse being blown, the node is not called.
    fn ask_wakes(&mut self, output_frame: Frame, frames: Samples) -> bool {
        let processor = &mut self.processor;
        match self.fuse.run(|| processor.wakes(output_frame, frames)) {
            Fused::Ran(wakes) => wakes,
            Fused::Skipped => false,
            Fused::Panicked(payload) | Fused::AlsoPanicked(payload) => {
                self.panic_payload = Some(payload);
                true
            }
        }
    }

    /// Writes silence to every audio output and in-place audio port and empties every event output
    /// and in-place event port, as the renderer does for a fused node.
    fn silence(&mut self) {
        self.rest.fill(F::SILENCE);
        self.fill_rest();
    }

    /// Gives every audio output and in-place port its rest values and no event, as a skipped node's
    /// read, and returns whether each audio output is silent: every channel of it rests at `+0.0`.
    fn fill_rest(&mut self) -> ArrayVec<bool, MAX_PORTS_PER_KIND> {
        let mut rest = self.rest.iter();
        let mut silent = ArrayVec::new();
        let outputs = self.audio_outputs.len();
        let in_place = self.audio_in_place.iter_mut().map(|feed| &mut feed.buffer);
        for (port, buffer) in self.audio_outputs.iter_mut().chain(in_place).enumerate() {
            let channels = buffer.channels();
            let mut all_zero = true;
            if channels != ChannelCount::EMPTY {
                for (plane, &value) in buffer.as_planes_mut().iter_mut().zip(rest.by_ref()) {
                    all_zero &= bytemuck::bytes_of(&value) == bytemuck::bytes_of(&F::SILENCE);
                    plane.fill(value);
                }
            }
            if port < outputs {
                // The declaration bounds the outputs, so the table holds them.
                let _ = silent.try_push(all_zero);
            }
        }
        for port in self
            .event_outputs
            .iter_mut()
            .chain(&mut self.event_in_place)
        {
            port.events.clear();
        }
        silent
    }

    /// Whether every sample of every audio output over the last block is finite.
    ///
    /// After a call with finite inputs it is the check that the node wrote every sample, because the
    /// outputs were NaN on entry.
    #[must_use]
    pub fn has_finite_outputs(&self) -> bool {
        self.audio_outputs.iter().all(|buffer| {
            let buffer = buffer.as_planes();
            buffer.channels() == ChannelCount::EMPTY
                || buffer
                    .slice(..self.last_block_frames.get())
                    .iter()
                    .all(|plane| plane.iter().all(|x| Into::<f64>::into(*x).is_finite()))
        })
    }

    /// The message of the panic that fused the node, if one did.
    #[must_use]
    pub fn panic_message(&self) -> Option<&str> {
        self.panic_payload.as_ref().map(Payload::message)
    }
}

/// Why [`NodeRig::run`] made no call.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RunError {
    /// The block is longer than the config's largest block.
    #[error("a block of {frames} frames is longer than the render's largest, {max}")]
    BlockTooLong {
        /// The frames asked for.
        frames: usize,
        /// The config's largest block.
        max: usize,
    },
    /// [`Io::new`] refused the call's views.
    #[error(transparent)]
    Io(#[from] IoError),
}
