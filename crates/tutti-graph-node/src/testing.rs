//! A rig that runs a node the way the renderer does, for the tests of a node and of the crates above.
//!
//! [`NodeRig`] owns the buffers of one node's ports. Each [`run`](NodeRig::run) fills every audio output with
//! NaN, empties every event output, builds the node's [`PortViews`] and [`Io`] and calls `process` under
//! a [`Fuse`]; a panic silences the outputs and counts one fault, and the node
//! is skipped from then on. It is built on the public API of this crate only.
//!
//! The NaN fill is the oracle of the rule that a node writes every sample of every audio output:
//! with finite inputs, [`outputs_finite`](NodeRig::outputs_finite) is false after a call that skipped one.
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
//! let config = RenderConfig::new(SampleRate::HZ_48000, MaxBlock::new(Samples::new(64)).unwrap()).mode(RenderMode::Realtime);
//! let declaration = Declaration::new(Latency::ZERO).audio_output(ChannelMap::MONO).build()?;
//! let [out] = declaration.audio_outputs().indices()?;
//! let mut rig = NodeRig::<f32>::new(declaration, Box::new(Ones), config);
//! rig.run(Samples::new(8), OutputFrame::new(Frame::ZERO, Alignment::new(Samples::ZERO), Arrival::new(Samples::ZERO)))?;
//! assert_eq!(rig.audio_output(out).plane(0), &[1.0; 8]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use crate::MAX_PORTS_PER_KIND;
use crate::{
    AudioInput, AudioMut, AudioOutput, Declaration, EmptyBlock, EventInput, EventMut, EventOutput,
    EventRate, EventSource, Io, Node, OutputFrame, PortIndex, PortViews, PrepareError, Processor,
    Rate, RenderConfig,
};
use arrayvec::ArrayVec;
use tutti_buffers::{ChannelCount, Float, Planes, PlanesBuf, PlanesMut};
use tutti_events::EventBuf;
use tutti_rt_panic::{Fuse, Fused, Payload};
use tutti_ump::Ump;
use tutti_units::Samples;

/// One node and the buffers of its ports, run block by block as the renderer runs it.
pub struct NodeRig<F: Float> {
    declaration: Declaration,
    config: RenderConfig,
    processor: Box<dyn Processor<F>>,
    audio_inputs: Vec<PlanesBuf<F>>,
    audio_outputs: Vec<PlanesBuf<F>>,
    audio_muts: Vec<PlanesBuf<F>>,
    event_inputs: Vec<EventBuf<Ump>>,
    event_outputs: Vec<EventBuf<Ump>>,
    event_muts: Vec<EventBuf<Ump>>,
    /// The rate of each event output, then of each in-place event port, kept across blocks.
    output_rates: Vec<EventRate>,
    mut_rates: Vec<EventRate>,
    /// Whether the last call marked each audio output silent, and whether it reported rest.
    marked_silent: ArrayVec<bool, MAX_PORTS_PER_KIND>,
    rest: bool,
    fuse: Fuse,
    payload: Option<Payload>,
    /// The frames of the last block: the part of each buffer a call wrote.
    last: Samples,
}

impl<F: Float> std::fmt::Debug for NodeRig<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeRig")
            .field("declaration", &self.declaration)
            .field("fused", &self.payload.is_some())
            .finish_non_exhaustive()
    }
}

/// The slots of an event buffer of rate `rate`. A rate too large for memory cannot be allocated, so it
/// is cut to what `usize` counts; the allocation then fails as any too-large one does.
fn slots(rate: Rate) -> usize {
    usize::try_from(rate.get()).unwrap_or(usize::MAX)
}

/// A buffer of `channels` channels and `frames` frames of silence; a buffer with no channel holds no frame.
fn buffer_of<F: Float>(channels: ChannelCount, frames: Samples) -> PlanesBuf<F> {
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
    #[must_use]
    pub fn new(
        declaration: Declaration,
        processor: Box<dyn Processor<F>>,
        config: RenderConfig,
    ) -> Self {
        let longest = config.max_block.samples();
        let audio_inputs = declaration
            .audio_inputs()
            .iter()
            .map(|(_, map)| buffer_of(map.channels(), longest))
            .collect();
        let audio_outputs = declaration
            .audio_outputs()
            .iter()
            .map(|(_, map)| buffer_of(map.channels(), longest))
            .collect();
        let audio_muts = declaration
            .audio_muts()
            .iter()
            .map(|(_, map)| buffer_of(map.channels(), longest))
            .collect();
        let input_rate = Rate::new(longest.get() as u64);
        let event_inputs = declaration
            .event_inputs()
            .iter()
            .map(|_| EventBuf::with_capacity(slots(input_rate)))
            .collect();
        let rate_of = |source: EventSource| {
            declaration
                .event_rate(source, |_| input_rate)
                .unwrap_or(Rate::ZERO)
        };
        let output_sources: Vec<_> = declaration
            .event_outputs()
            .iter()
            .map(|(port, _)| rate_of(EventSource::Output(port)))
            .collect();
        let mut_sources: Vec<_> = declaration
            .event_muts()
            .iter()
            .map(|(port, _)| rate_of(EventSource::Mut(port)))
            .collect();
        let event_outputs = output_sources
            .iter()
            .map(|&rate| EventBuf::with_capacity(slots(rate)))
            .collect();
        let event_muts = mut_sources
            .iter()
            .map(|&rate| EventBuf::with_capacity(slots(rate)))
            .collect();
        let output_rates = output_sources
            .iter()
            .map(|&rate| EventRate::new(rate, config.max_block))
            .collect();
        let mut_rates = mut_sources
            .iter()
            .map(|&rate| EventRate::new(rate, config.max_block))
            .collect();
        Self {
            declaration,
            config,
            processor,
            audio_inputs,
            audio_outputs,
            audio_muts,
            event_inputs,
            event_outputs,
            event_muts,
            output_rates,
            mut_rates,
            marked_silent: ArrayVec::new(),
            rest: false,
            fuse: Fuse::new(),
            payload: None,
            last: longest,
        }
    }

    /// A rig over what `node` prepares for `config`.
    ///
    /// # Errors
    ///
    /// The node's [`PrepareError`].
    pub fn prepare(node: &mut impl Node<F>, config: RenderConfig) -> Result<Self, PrepareError> {
        let (declaration, processor) = node.prepare(&config)?;
        Ok(Self::new(declaration, processor, config))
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
        self.audio_inputs[port.position()].as_planes_mut()
    }

    /// The events at event input `port`, to fill before a [`run`](Self::run) through
    /// [`EventBuf::events_mut`].
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration.
    pub fn event_input_mut(&mut self, port: EventInput) -> &mut EventBuf<Ump> {
        &mut self.event_inputs[port.position()]
    }

    /// The whole buffer of in-place audio port `port`: fill it before a [`run`](Self::run), and read
    /// what the call left in it after.
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration.
    pub fn audio_mut(&mut self, port: AudioMut) -> PlanesMut<'_, F> {
        self.audio_muts[port.position()].as_planes_mut()
    }

    /// The events of in-place event port `port`: fill them before a [`run`](Self::run), and read
    /// what the call left after.
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration.
    pub fn event_mut(&mut self, port: EventMut) -> &mut EventBuf<Ump> {
        &mut self.event_muts[port.position()]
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
        buffer.slice(..self.last.get())
    }

    /// The events at event output `port`, as the last call left them.
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration.
    #[must_use]
    pub fn event_output(&self, port: EventOutput) -> &EventBuf<Ump> {
        &self.event_outputs[port.position()]
    }

    /// Whether the last call marked audio output `port` silent.
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration, or no call has run.
    #[must_use]
    pub fn audio_output_marked_silent(&self, port: AudioOutput) -> bool {
        self.marked_silent[port.position()]
    }

    /// Whether the last call reported rest.
    #[must_use]
    pub const fn rest_reported(&self) -> bool {
        self.rest
    }

    /// The events every event port of the node refused past its rate since the rig was made.
    #[must_use]
    pub fn rate_refused(&self) -> u64 {
        self.output_rates
            .iter()
            .chain(&self.mut_rates)
            .map(EventRate::refused)
            .sum()
    }

    /// Calls the node once for a block of `frames` frames output as `output` says.
    ///
    /// Before the call every audio output holds NaN and every event output is empty. A panic in the
    /// node blows the fuse, silences every output of this call and counts one fault; a node that is
    /// already fused is not called and its outputs are silent.
    ///
    /// # Errors
    ///
    /// [`EmptyBlock`] when `frames` is zero. A refused call changes nothing: the outputs, the events
    /// and the last block's length are as the call before left them.
    ///
    /// # Panics
    ///
    /// If `frames` is longer than the config's largest block.
    pub fn run(&mut self, frames: Samples, output: OutputFrame) -> Result<(), EmptyBlock> {
        if frames.is_zero() {
            return Err(EmptyBlock);
        }
        assert!(
            frames <= self.config.max_block.samples(),
            "the block is longer than the render's largest"
        );
        self.last = frames;
        for out in &mut self.audio_outputs {
            let nan = F::from_design(f64::NAN);
            out.as_planes_mut()
                .iter_mut()
                .for_each(|plane| plane.fill(nan));
        }
        self.event_outputs.iter_mut().for_each(EventBuf::clear);
        let Self {
            processor,
            audio_inputs,
            audio_outputs,
            audio_muts,
            event_inputs,
            event_outputs,
            event_muts,
            output_rates,
            mut_rates,
            fuse,
            ..
        } = self;
        let start = output.block_start();
        let mut views = PortViews::new();
        for buf in audio_inputs.iter() {
            views
                .push_audio_input(buf.as_planes(), false)
                .expect("the declaration bounds the ports");
        }
        for buf in audio_outputs.iter_mut() {
            views
                .push_audio_output(buf.as_planes_mut())
                .expect("the declaration bounds the ports");
        }
        for buf in event_inputs.iter() {
            views
                .push_event_input(buf)
                .expect("the declaration bounds the ports");
        }
        for (buf, rate) in event_outputs.iter_mut().zip(output_rates.iter_mut()) {
            views
                .push_event_output(buf, rate, start)
                .expect("the declaration bounds the ports");
        }
        for buf in audio_muts.iter_mut() {
            views
                .push_audio_mut(buf.as_planes_mut(), false)
                .expect("the declaration bounds the ports");
        }
        for (buf, rate) in event_muts.iter_mut().zip(mut_rates.iter_mut()) {
            views
                .push_event_mut(buf, rate, start)
                .expect("the declaration bounds the ports");
        }
        let mut io = Io::new(&mut views, frames, output)?;
        let ran = fuse.run(|| processor.process(&mut io));
        // A table of at most `MAX_PORTS_PER_KIND`, so a call allocates nothing.
        let marked_silent: ArrayVec<bool, MAX_PORTS_PER_KIND> =
            views.audio_outputs_marked_silent().collect();
        let rest = views.rest_reported();
        drop(views);
        self.marked_silent = marked_silent;
        self.rest = rest;
        match ran {
            Fused::Ran(()) => {}
            Fused::Panicked(payload) | Fused::AlsoPanicked(payload) => {
                self.payload = Some(payload);
                self.silence();
            }
            Fused::Skipped => self.silence(),
        }
        Ok(())
    }

    /// Writes silence to every audio output and in-place audio port and empties every event output
    /// and in-place event port, as the renderer does for a fused node.
    fn silence(&mut self) {
        for out in self.audio_outputs.iter_mut().chain(&mut self.audio_muts) {
            if out.channels() != ChannelCount::EMPTY {
                out.as_planes_mut().silence();
            }
        }
        self.event_outputs
            .iter_mut()
            .chain(&mut self.event_muts)
            .for_each(EventBuf::clear);
    }

    /// Whether every sample of every audio output over the last block is finite.
    ///
    /// After a call with finite inputs it is the check that the node wrote every sample, because the
    /// outputs were NaN on entry.
    #[must_use]
    pub fn outputs_finite(&self) -> bool {
        self.audio_outputs.iter().all(|buffer| {
            let buffer = buffer.as_planes();
            buffer.channels() == ChannelCount::EMPTY
                || buffer
                    .slice(..self.last.get())
                    .iter()
                    .all(|plane| plane.iter().all(|x| Into::<f64>::into(*x).is_finite()))
        })
    }

    /// The message of the panic that fused the node, if one did.
    #[must_use]
    pub fn panic_message(&self) -> Option<&str> {
        self.payload.as_ref().map(Payload::message)
    }
}
