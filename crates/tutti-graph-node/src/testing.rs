//! A rig that runs a node the way the renderer does, for the tests of a node and of the crates above.
//!
//! [`Rig`] owns the buffers of one node's ports. Each [`run`](Rig::run) fills every audio output with
//! NaN, empties every event output, builds the node's [`Views`] and [`Io`] and calls `process` under
//! a [`Fuse`]; a panic silences the outputs and counts one fault, and the node
//! is skipped from then on. It is built on the public API of this crate only.
//!
//! The NaN fill is the oracle of the rule that a node writes every sample of every audio output:
//! with finite inputs, [`outputs_finite`](Rig::outputs_finite) is false after a call that skipped one.
//!
//! ```
//! use tutti_buffers::{ChannelMap, Float};
//! use tutti_graph_node::testing::Rig;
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
//! let config = RenderConfig {
//!     rate: SampleRate::HZ_48000,
//!     max_block: MaxBlock::of(Samples::new(64)),
//!     mode: RenderMode::Realtime,
//! };
//! let declaration = Declaration::new(Latency::ZERO).audio_output(ChannelMap::MONO).build()?;
//! let [out] = declaration.audio_outputs().indices()?;
//! let mut rig = Rig::<f32>::new(declaration, Box::new(Ones), config);
//! rig.run(Samples::new(8), OutputFrame::new(Frame::ZERO, Alignment::new(Samples::ZERO), Arrival::new(Samples::ZERO)))?;
//! assert_eq!(rig.output(out).plane(0), &[1.0; 8]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use crate::{
    AudioInput, AudioOutput, Declaration, EmptyBlock, EventInput, EventOutput, Io, Node,
    OutputFrame, PortIndex, PrepareError, Processor, RenderConfig, Views,
};
use tutti_buffers::{ChannelCount, Float, Planes, PlanesBuf, PlanesMut};
use tutti_events::EventBuf;
use tutti_rt_panic::{Fuse, Fused, Payload};
use tutti_ump::Ump;
use tutti_units::Samples;

/// One node and the buffers of its ports, run block by block as the renderer runs it.
pub struct Rig<F: Float> {
    declaration: Declaration,
    config: RenderConfig,
    processor: Box<dyn Processor<F>>,
    audio_in: Vec<PlanesBuf<F>>,
    audio_out: Vec<PlanesBuf<F>>,
    events_in: Vec<EventBuf<Ump>>,
    events_out: Vec<EventBuf<Ump>>,
    fuse: Fuse,
    faults: u64,
    payload: Option<Payload>,
    /// The frames of the last block: the part of each run a call wrote.
    last: Samples,
}

impl<F: Float> std::fmt::Debug for Rig<F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rig")
            .field("declaration", &self.declaration)
            .field("faults", &self.faults)
            .finish_non_exhaustive()
    }
}

/// A run of `channels` channels and `frames` frames of silence; a run with no channel holds no frame.
fn run_of<F: Float>(channels: ChannelCount, frames: Samples) -> PlanesBuf<F> {
    if channels == ChannelCount::EMPTY {
        PlanesBuf::new(channels)
    } else {
        PlanesBuf::zero(channels, frames)
    }
}

impl<F: Float> Rig<F> {
    /// A rig over `processor`, with a buffer for each port of `declaration`, each as long as
    /// `config`'s largest block. Input audio starts as silence and event inputs start empty.
    #[must_use]
    pub fn new(
        declaration: Declaration,
        processor: Box<dyn Processor<F>>,
        config: RenderConfig,
    ) -> Self {
        let longest = config.max_block.samples();
        let audio_in = declaration
            .audio_inputs()
            .iter()
            .map(|(_, map)| run_of(map.channels(), longest))
            .collect();
        let audio_out = declaration
            .audio_outputs()
            .iter()
            .map(|(_, map)| run_of(map.channels(), longest))
            .collect();
        let events_in = declaration
            .event_inputs()
            .iter()
            .map(|_| EventBuf::with_capacity(longest.get().max(1)))
            .collect();
        let events_out = declaration
            .event_outputs()
            .iter()
            .map(|(_, capacity)| EventBuf::with_capacity(capacity.get()))
            .collect();
        Self {
            declaration,
            config,
            processor,
            audio_in,
            audio_out,
            events_in,
            events_out,
            fuse: Fuse::new(),
            faults: 0,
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

    /// The whole run of audio input `port`, to fill before a [`run`](Self::run).
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration.
    pub fn input_mut(&mut self, port: AudioInput) -> PlanesMut<'_, F> {
        self.audio_in[port.position()].as_planes_mut()
    }

    /// The events at event input `port`, to fill before a [`run`](Self::run) through
    /// [`EventBuf::events_mut`].
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration.
    pub fn events_in_mut(&mut self, port: EventInput) -> &mut EventBuf<Ump> {
        &mut self.events_in[port.position()]
    }

    /// Audio output `port` over the frames of the last block, as the call left it.
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration.
    #[must_use]
    pub fn output(&self, port: AudioOutput) -> Planes<'_, F> {
        let run = self.audio_out[port.position()].as_planes();
        if run.channels() == ChannelCount::EMPTY {
            return run;
        }
        run.slice(..self.last.get())
    }

    /// The events at event output `port`, as the last call left them.
    ///
    /// # Panics
    ///
    /// If `port` is not a port of this rig's declaration.
    #[must_use]
    pub fn events_out(&self, port: EventOutput) -> &EventBuf<Ump> {
        &self.events_out[port.position()]
    }

    /// Calls the node once for a block of `frames` frames output as `output` says.
    ///
    /// Before the call every audio output holds NaN and every event output is empty. A panic in the
    /// node blows the fuse, silences every output of this call and counts one fault; a node that is
    /// already fused is not called and its outputs are silent.
    ///
    /// # Errors
    ///
    /// [`EmptyBlock`] when `frames` is zero.
    ///
    /// # Panics
    ///
    /// If `frames` is longer than the config's largest block.
    pub fn run(&mut self, frames: Samples, output: OutputFrame) -> Result<(), EmptyBlock> {
        assert!(
            frames <= self.config.max_block.samples(),
            "the block is longer than the render's largest"
        );
        self.last = frames;
        for out in &mut self.audio_out {
            let nan = F::from_design(f64::NAN);
            out.as_planes_mut()
                .iter_mut()
                .for_each(|plane| plane.fill(nan));
        }
        self.events_out.iter_mut().for_each(EventBuf::clear);
        let Self {
            processor,
            audio_in,
            audio_out,
            events_in,
            events_out,
            fuse,
            ..
        } = self;
        let mut views = Views::new();
        for buf in audio_in.iter() {
            views
                .push_audio_in(buf.as_planes())
                .expect("the declaration bounds the ports");
        }
        for buf in audio_out.iter_mut() {
            views
                .push_audio_out(buf.as_planes_mut())
                .expect("the declaration bounds the ports");
        }
        for buf in events_in.iter() {
            views
                .push_events_in(buf)
                .expect("the declaration bounds the ports");
        }
        for buf in events_out.iter_mut() {
            views
                .push_events_out(buf)
                .expect("the declaration bounds the ports");
        }
        let mut io = Io::new(&mut views, frames, output)?;
        let ran = fuse.run(|| processor.process(&mut io));
        drop(views);
        match ran {
            Fused::Ran(()) => {}
            Fused::Panicked(payload) | Fused::Raced(payload) => {
                self.faults += 1;
                self.payload = Some(payload);
                self.silence();
            }
            Fused::Skipped => self.silence(),
        }
        Ok(())
    }

    /// Writes silence to every audio output and empties every event output, as the renderer does for
    /// a fused node.
    fn silence(&mut self) {
        for out in &mut self.audio_out {
            if out.channels() != ChannelCount::EMPTY {
                out.as_planes_mut().silence();
            }
        }
        self.events_out.iter_mut().for_each(EventBuf::clear);
    }

    /// Whether every sample of every audio output over the last block is finite.
    ///
    /// After a call with finite inputs it is the check that the node wrote every sample, because the
    /// outputs were NaN on entry.
    #[must_use]
    pub fn outputs_finite(&self) -> bool {
        self.audio_out.iter().all(|run| {
            let run = run.as_planes();
            run.channels() == ChannelCount::EMPTY
                || run
                    .slice(..self.last.get())
                    .iter()
                    .all(|plane| plane.iter().all(|x| Into::<f64>::into(*x).is_finite()))
        })
    }

    /// The number of calls that panicked: zero, or one, because the fuse refuses every later call.
    #[must_use]
    pub fn faults(&self) -> u64 {
        self.faults
    }

    /// The message of the panic that fused the node, if one did.
    #[must_use]
    pub fn panic_message(&self) -> Option<&str> {
        self.payload.as_ref().map(Payload::message)
    }
}
