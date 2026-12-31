//! What a check feeds a node: the node, the shape of its inputs and the blocks of a script.

use crate::sink::Readings;
use std::fmt;
use tutti_buffers::{Float, PlanesMut};
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    AudioInPlace, AudioInput, AudioOutput, Declaration, EventInPlace, EventInput, EventOutput, Node,
};
use tutti_ump::Ump;
use tutti_units::Samples;

/// A hook that runs once, before the call that starts at its frame of the script.
pub(crate) struct TweakAt {
    frame: u64,
    /// `None` once it has run.
    tweak: Option<Box<dyn FnOnce()>>,
}

/// A node under test, with the hook that moves its controls between blocks.
pub struct Instance<F: Float> {
    pub(crate) node: Box<dyn Node<F>>,
    pub(crate) tweak: Box<dyn FnMut(usize)>,
    pub(crate) tweaks_at: Vec<TweakAt>,
    /// The events of each event input, by the position of the port, each list sorted by the frame
    /// of the script its offset counts.
    pub(crate) events: Vec<Vec<Timed<Ump>>>,
    /// What each signal input reads, by the position of the port, wherever a script gives it noise.
    pub(crate) sounds: Vec<Option<Source>>,
    /// Whether the event outputs give nothing.
    pub(crate) quiet_events: bool,
    /// Whether an event input given nothing stays empty: a note would be taken for part of the
    /// response where a delay is read.
    pub(crate) is_without_crate_notes: bool,
    /// What reads the node where it has no output.
    pub(crate) readings: Option<Readings>,
    /// The frames of sound each check plays at least before its own.
    pub(crate) longest_delay: usize,
    /// The planes of the audio outputs that are exact zeros by design, by port and channel, with
    /// the reason of each.
    pub(crate) silent_outputs: Vec<(usize, usize, &'static str)>,
    /// The control inputs the case cannot show to be read, with the reason of each.
    pub(crate) unread_controls: Vec<(usize, &'static str)>,
}

impl<F: Float> fmt::Debug for Instance<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Instance").finish_non_exhaustive()
    }
}

impl<F: Float> Instance<F> {
    /// Returns a case that feeds `node` what each check plays and nothing of its own.
    ///
    /// # Examples
    ///
    /// ```
    /// # mod nodes {
    /// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
    /// # }
    /// # use nodes::*;
    /// use tutti_graph_contract::Instance;
    ///
    /// let case = Instance::<f32>::new(Gain(0.5));
    /// # let _ = case;
    /// ```
    pub fn new(node: impl Node<F> + 'static) -> Self {
        Self {
            node: Box::new(node),
            tweak: Box::new(|_| {}),
            tweaks_at: Vec::new(),
            events: Vec::new(),
            sounds: Vec::new(),
            quiet_events: false,
            is_without_crate_notes: false,
            readings: None,
            longest_delay: 0,
            silent_outputs: Vec::new(),
            unread_controls: Vec::new(),
        }
    }

    /// Has the signal input at `port` read `source` wherever a check would play noise.
    ///
    /// `port` counts the signal inputs from 0. Use it for an input that cannot take noise as sound,
    /// such as a gate that opens at 0.5, which noise of amplitude 0.5 never does.
    ///
    /// # Examples
    ///
    /// ```
    /// # mod nodes {
    /// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
    /// # }
    /// # use nodes::*;
    /// use tutti_graph_contract::{Calls, InputBlock, Instance, Shape, Source, render};
    /// use tutti_graph_node::RenderConfig;
    ///
    /// let case = Instance::<f32>::new(Gain(0.5)).with_sound(0, Source::Constant(1.0));
    /// let blocks = [InputBlock::new(4, Source::Noise(0.5), Source::Silence)];
    /// let shape = Shape::new(1, 0);
    /// let heard = render(case, shape, RenderConfig::default(), &blocks, Calls::EveryBlock)?;
    /// assert_eq!(heard.blocks, [vec![0.5; 4]]);
    /// # Ok::<(), tutti_graph_contract::Failure>(())
    /// ```
    #[must_use]
    pub fn with_sound(mut self, port: usize, source: Source) -> Self {
        if self.sounds.len() <= port {
            self.sounds.resize(port + 1, None);
        }
        self.sounds[port] = Some(source);
        self
    }

    /// Says that the node may give something `frames` after what caused it, so that each check
    /// plays at least that much sound before what it compares. The check of idle lengthens each
    /// silence of its script by twice that in place of it.
    ///
    /// A check plays until the node is heard. A node that passes its input beside a delayed one,
    /// such as an echo, a chorus or a reverb, is heard at once, and its delay needs this to be
    /// checked.
    ///
    /// # Examples
    ///
    /// ```
    /// # mod nodes {
    /// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
    /// # }
    /// # use nodes::*;
    /// use tutti_graph_contract::{Instance, Shape, writes_every_output_sample};
    /// use tutti_graph_node::RenderConfig;
    /// use tutti_units::Samples;
    ///
    /// // As an echo of half a second at 48 kHz would be given.
    /// let echo = || Instance::<f32>::new(Gain(0.5)).with_longest_delay(Samples::new(24_000));
    /// writes_every_output_sample(echo, Shape::new(1, 0), RenderConfig::default())?;
    /// # Ok::<(), tutti_graph_contract::Failure>(())
    /// ```
    #[must_use]
    pub fn with_longest_delay(mut self, frames: Samples) -> Self {
        self.longest_delay = frames.get();
        self
    }

    /// Says that channel `channel` of the audio output `port` is exact zeros in all a check
    /// plays, for `reason`, such as a side channel of two inputs that read the same.
    ///
    /// The check of the cut (and so [`output_does_not_depend_on_the_cut`]) holds every other
    /// plane of the outputs to sound somewhere, and refuses one so named that does: a node with one
    /// output stuck at zero would pass all the others.
    ///
    /// [`output_does_not_depend_on_the_cut`]: crate::output_does_not_depend_on_the_cut
    ///
    /// # Examples
    ///
    /// ```
    /// # mod nodes {
    /// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
    /// # }
    /// # use nodes::*;
    /// use tutti_graph_contract::Instance;
    ///
    /// let case = Instance::<f32>::new(Gain(0.0)).with_silent_output(0, 0, "its level is 0");
    /// ```
    #[must_use]
    pub fn with_silent_output(mut self, port: usize, channel: usize, reason: &'static str) -> Self {
        self.silent_outputs.push((port, channel, reason));
        self
    }

    /// Says that the control input `input` moves nothing in what the check of control inputs
    /// plays, for `reason`, such as a release that only acts on a signal louder than the check
    /// gives. `input` counts the control inputs from 0.
    ///
    /// [`every_control_input_is_read`] refuses an input the shape does not have, and one named
    /// here that does move the output.
    ///
    /// [`every_control_input_is_read`]: crate::every_control_input_is_read
    ///
    /// # Examples
    ///
    /// ```
    /// # mod nodes {
    /// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
    /// # }
    /// # use nodes::*;
    /// use tutti_graph_contract::Instance;
    ///
    /// let case = Instance::<f32>::new(Gain(0.5)).with_unread_control_input(0, "it has no curve");
    /// ```
    #[must_use]
    pub fn with_unread_control_input(mut self, input: usize, reason: &'static str) -> Self {
        self.unread_controls.push((input, reason));
        self
    }

    /// What the signal input at `port` reads where a script gives it `source`.
    pub(crate) fn sound_of(&self, port: usize, source: Source) -> Source {
        match (source, self.sounds.get(port)) {
            (Source::Noise(_), Some(&Some(sound))) => sound,
            _ => source,
        }
    }

    /// Gives these events to the event input at `port`, in place of the crate's notes.
    ///
    /// `port` counts the node's event inputs from 0, in the order it declares them. The offset of
    /// each event counts frames from the start of what a check plays, not from the start of a
    /// block. Every call gets the events that fall in it, as a graph gives them.
    ///
    /// A call has room for one event for each frame of the largest block.
    ///
    /// # Examples
    ///
    /// ```
    /// # mod nodes {
    /// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
    /// # }
    /// # use nodes::*;
    /// # use tutti_ump::Ump;
    /// # use tutti_units::Samples;
    /// use tutti_events::Timed;
    /// use tutti_graph_contract::{Calls, InputBlock, Instance, Shape, Source, render};
    /// use tutti_graph_node::RenderConfig;
    ///
    /// // A Note On at the third frame.
    /// let note_on = Ump::masked([0x4090_3C00, 0xC000_0000, 0, 0]);
    /// let case = Instance::<f32>::new(Gate::new().0)
    ///     .with_events(0, [Timed::new(Samples::new(2), note_on)]);
    /// let blocks = [InputBlock::new(4, Source::Constant(1.0), Source::Silence)];
    /// let shape = Shape::new(1, 0);
    /// let heard = render(case, shape, RenderConfig::default(), &blocks, Calls::EveryBlock)?;
    /// assert_eq!(heard.blocks, [vec![0.0, 0.0, 1.0, 1.0]]);
    /// # Ok::<(), tutti_graph_contract::Failure>(())
    /// ```
    #[must_use]
    pub fn with_events(
        mut self,
        port: usize,
        events: impl IntoIterator<Item = Timed<Ump>>,
    ) -> Self {
        if self.events.len() <= port {
            self.events.resize_with(port + 1, Vec::new);
        }
        self.events[port].extend(events);
        self.events[port].sort_by_key(|event| event.offset);
        self
    }

    /// Says that the event outputs of the node send nothing in these checks.
    ///
    /// A check then fails when one sends an event. Without this, a check fails when one sends none,
    /// since it would compare nothing. It is for a node whose outputs carry another program's
    /// events, such as a plugin's.
    ///
    /// # Examples
    ///
    /// ```
    /// # mod nodes {
    /// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
    /// # }
    /// # use nodes::*;
    /// use tutti_graph_contract::Instance;
    ///
    /// let case = Instance::<f32>::new(Gain(0.5)).with_quiet_event_outputs();
    /// # let _ = case;
    /// ```
    #[must_use]
    pub const fn with_quiet_event_outputs(mut self) -> Self {
        self.quiet_events = true;
        self
    }

    /// The events of `port` in the frames `start..end` of the script, their offsets counted from
    /// `start`.
    pub(crate) fn events_in(
        &self,
        port: usize,
        start: u64,
        end: u64,
    ) -> impl Iterator<Item = Timed<Ump>> + '_ {
        self.events
            .get(port)
            .into_iter()
            .flatten()
            .filter(move |event| (start..end).contains(&frame_of(event)))
            .map(move |event| Timed {
                offset: Samples::new((frame_of(event) - start) as usize),
                value: event.value,
            })
    }

    /// Moves each event from `frame` on `by` frames later, as the sound of a script that starts
    /// that much later needs its events.
    pub(crate) fn delay_events_from(&mut self, frame: u64, by: usize) {
        for events in &mut self.events {
            for event in events {
                if frame_of(event) >= frame {
                    event.offset = Samples::new(event.offset.get() + by);
                }
            }
        }
    }

    /// Gives the events of each port again from `frame` on, where the port has none from there on:
    /// a case's events are placed before it knows how long a silence a check plays.
    pub(crate) fn repeat_events_from(&mut self, frame: u64) {
        for events in &mut self.events {
            if events.iter().all(|event| frame_of(event) < frame) {
                let again: Vec<_> = events
                    .iter()
                    .map(|event| Timed {
                        offset: Samples::new(event.offset.get() + frame as usize),
                        value: event.value,
                    })
                    .collect();
                events.extend(again);
            }
        }
    }

    /// Drops the events before `frame` of the script.
    pub(crate) fn drop_events_before(&mut self, frame: u64) {
        for events in &mut self.events {
            events.retain(|event| frame_of(event) >= frame);
        }
    }

    /// Calls `tweak` with the number of the block before each block a check plays.
    ///
    /// It drives a node whose knobs move while it plays. The blocks are the check's own, so a knob
    /// turned this way moves at other frames when the blocks are cut another way: the check of the
    /// cut does not call it. [`with_tweak_at`](Self::with_tweak_at) moves a knob at a frame.
    ///
    /// # Examples
    ///
    /// ```
    /// # mod nodes {
    /// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
    /// # }
    /// # use nodes::*;
    /// use std::sync::atomic::Ordering;
    /// use tutti_graph_contract::Instance;
    ///
    /// let (gate, level) = Gate::new();
    /// let case = Instance::<f32>::new(gate).with_tweak(move |block| {
    ///     let value = if block % 2 == 0 { 1.0_f32 } else { 0.5 };
    ///     level.store(value.to_bits(), Ordering::Relaxed);
    /// });
    /// # let _ = case;
    /// ```
    #[must_use]
    pub fn with_tweak(mut self, tweak: impl FnMut(usize) + 'static) -> Self {
        self.tweak = Box::new(tweak);
        self
    }

    /// Calls `tweak` once, right before the frame `frame` is played.
    ///
    /// `frame` counts from the start of what a check plays. A block it falls in is played as two
    /// calls, so the knob moves at that frame however the blocks are cut.
    ///
    /// # Examples
    ///
    /// ```
    /// # mod nodes {
    /// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
    /// # }
    /// # use nodes::*;
    /// use std::sync::atomic::Ordering;
    /// use tutti_graph_contract::{Instance, Shape, output_does_not_depend_on_the_cut};
    /// use tutti_graph_node::RenderConfig;
    ///
    /// let make = || {
    ///     let (gate, level) = Gate::new();
    ///     Instance::<f32>::new(gate).with_tweak_at(100, move || {
    ///         level.store(0.5_f32.to_bits(), Ordering::Relaxed);
    ///     })
    /// };
    /// let shape = Shape::new(1, 0);
    /// output_does_not_depend_on_the_cut(make, shape, RenderConfig::default())?;
    /// # Ok::<(), tutti_graph_contract::Failure>(())
    /// ```
    #[must_use]
    pub fn with_tweak_at(mut self, frame: u64, tweak: impl FnOnce() + 'static) -> Self {
        self.tweaks_at.push(TweakAt {
            frame,
            tweak: Some(Box::new(tweak)),
        });
        self
    }

    /// The frame, past `start` and before `end`, of the next tweak that has not run, if any.
    pub(crate) fn next_tweak_frame(&self, start: u64, end: u64) -> Option<u64> {
        self.tweaks_at
            .iter()
            .filter(|due| due.tweak.is_some() && due.frame > start && due.frame < end)
            .map(|due| due.frame)
            .min()
    }

    /// Runs the tweaks due at or before `frame`, in the order they were added.
    pub(crate) fn run_tweaks_due(&mut self, frame: u64) {
        for due in &mut self.tweaks_at {
            if due.frame <= frame
                && let Some(tweak) = due.tweak.take()
            {
                tweak();
            }
        }
    }
}

/// The frames from the start of a stretch of sound to the crate's Note On.
const NOTE_AFTER: u64 = 3;
/// How long the crate's note is held, and how often it is played again in a long stretch.
const NOTE_LENGTH: u64 = 1_024;
const NOTE_EVERY: u64 = 2_048;
/// Note On and Note Off of note 60 on the first channel, as MIDI 2.0 channel voice messages.
const NOTE_ON: [u32; 4] = [0x4090_3C00, 0xC000_0000, 0, 0];
const NOTE_OFF: [u32; 4] = [0x4080_3C00, 0x8000_0000, 0, 0];

/// The events of an event input a case gives nothing: a note in every stretch of blocks whose
/// signal inputs read sound, at its start and again every [`NOTE_EVERY`] frames, each ended
/// inside the stretch. `first_frame` is the graph frame of the script's first block; the offsets
/// of the events are graph frames. A block of silence has no event, so a node can still rest.
pub(crate) fn default_events(script: &[InputBlock], first_frame: u64) -> Vec<Timed<Ump>> {
    let mut events = Vec::new();
    let mut stretch: Option<u64> = None;
    let mut frame = first_frame;
    let ends = script
        .iter()
        .map(|block| (block.frames as u64, block.signals[0] != Source::Silence))
        .chain([(0, false)]);
    for (frames, sounds) in ends {
        if sounds {
            stretch.get_or_insert(frame);
        } else if let Some(start) = stretch.take() {
            notes(start, frame, &mut events);
        }
        frame += frames;
    }
    events
}

fn notes(start: u64, end: u64, events: &mut Vec<Timed<Ump>>) {
    let mut on = start + NOTE_AFTER;
    while on + 1 < end {
        let off = (on + NOTE_LENGTH).min(end - 1);
        for (at, words) in [(on, NOTE_ON), (off, NOTE_OFF)] {
            events.push(Timed::new(Samples::new(at as usize), Ump::masked(words)));
        }
        on += NOTE_EVERY;
    }
}

/// The frame of the script an event given to an [`Instance`] is at.
fn frame_of(event: &Timed<Ump>) -> u64 {
    event.offset.get() as u64
}

/// How many audio inputs of a node carry sound, and how many are control inputs.
///
/// The signal inputs come first, of any width; the control inputs follow them, each mono. A node's
/// declaration does not say which is which, and a check plays them differently.
///
/// # Examples
///
/// ```
/// use tutti_graph_contract::Shape;
///
/// // A filter with one input and a cutoff control.
/// let shape = Shape::new(1, 1);
/// assert_eq!(shape.signals + shape.controls, 2);
/// ```
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    /// The audio input ports that carry sound.
    pub signals: usize,
    /// The mono control inputs that follow them.
    pub controls: usize,
}

impl Shape {
    /// The shape of `signals` audio inputs that carry sound and `controls` control inputs.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_contract::Shape;
    ///
    /// let shape = Shape::new(2, 1);
    /// assert_eq!((shape.signals, shape.controls), (2, 1));
    /// ```
    #[must_use]
    pub const fn new(signals: usize, controls: usize) -> Self {
        Self { signals, controls }
    }
}

/// What an audio input reads over a block.
///
/// # Examples
///
/// ```
/// use tutti_graph_contract::Source;
///
/// assert_eq!(Source::Constant(0.25).sample_at(0, 0, 7), 0.25);
/// assert_eq!(Source::Impulse(7).sample_at(0, 0, 7), 1.0);
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    /// Exact zeros, marked silent on the rig where a check marks.
    Silence,
    /// Noise in `-amplitude..amplitude`, the same for the same port, channel and frame.
    Noise(f64),
    /// One value in every sample, a NaN or an infinity for a block of non-finite input.
    Constant(f64),
    /// A 1.0 at this frame of the script (counted from the first block) and zeros elsewhere.
    Impulse(u64),
    /// Zeros before this frame of the script and 1.0 from it on.
    Step(u64),
    /// A sine of amplitude 1 and this many cycles per frame, from the first frame of the script.
    Sine(f64),
    /// A sine of this amplitude and this many cycles per frame, from the first frame of the script.
    Tone {
        /// The peak of the sine.
        amplitude: f64,
        /// The cycles it makes in a frame.
        cycles: f64,
    },
    /// One constant for each channel: channel `c` reads `levels[c]`, and a channel past the fourth
    /// reads 0.
    Levels([f64; 4]),
    /// A 1.0 at this frame of the script on this channel only, and zeros elsewhere.
    ImpulseOn(usize, u64),
    /// The noise of [`Noise`](Self::Noise) in `-amplitude..amplitude`, moved to a quarter of a
    /// `step` over the multiple of `step` below it: no sample is within a quarter of a step of a
    /// point where a staircase of that step, rounded to the nearest or downwards, changes. Both
    /// widths hold a sample exactly while `amplitude / step` is under `2^21`.
    BetweenSteps {
        /// The noise is in `-amplitude..amplitude` before it is moved.
        amplitude: f64,
        /// The step of the staircase.
        step: f64,
    },
}

impl Source {
    /// Returns the sample an input reads at `frame`, counted from the start of what a check plays.
    ///
    /// `port` counts the signal inputs and then the control inputs, from 0.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_contract::Source;
    ///
    /// let silent = Source::Silence.sample_at(0, 0, 3);
    /// assert_eq!(silent, 0.0);
    /// // Noise is the same for the same port, channel and frame.
    /// let noise = Source::Noise(0.5);
    /// assert_eq!(noise.sample_at(0, 0, 3), noise.sample_at(0, 0, 3));
    /// ```
    #[must_use]
    pub fn sample_at(self, port: usize, channel: usize, frame: u64) -> f64 {
        match self {
            Self::Silence => 0.0,
            Self::Noise(amplitude) => {
                let key = frame
                    ^ ((port as u64) << 56)
                    ^ ((channel as u64) << 48)
                    ^ 0x9E37_79B9_7F4A_7C15;
                amplitude * (2.0 * unit_interval(splitmix(key)) - 1.0)
            }
            Self::Constant(value) => value,
            Self::Impulse(at) => f64::from(frame == at),
            Self::Step(at) => f64::from(frame >= at),
            Self::Sine(cycles) => (std::f64::consts::TAU * cycles * frame as f64).sin(),
            Self::Tone { amplitude, cycles } => {
                amplitude * Self::Sine(cycles).sample_at(port, channel, frame)
            }
            Self::Levels(levels) => levels.get(channel).copied().unwrap_or(0.0),
            Self::ImpulseOn(on, at) => f64::from(channel == on && frame == at),
            Self::BetweenSteps { amplitude, step } => {
                let noise = Self::Noise(amplitude).sample_at(port, channel, frame);
                ((noise / step).floor() + 0.25) * step
            }
        }
    }
}

/// One block a check plays: its length, and what each audio input reads.
///
/// # Examples
///
/// ```
/// use tutti_graph_contract::{InputBlock, Source};
///
/// let block = InputBlock::new(64, Source::Noise(0.5), Source::Silence)
///     .with_control(1, Source::Constant(0.25));
/// assert_eq!(block.frames, 64);
/// assert_eq!(block.controls[1], Source::Constant(0.25));
/// ```
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InputBlock {
    /// The frames of the block.
    pub frames: usize,
    /// What each signal input reads, in the order of the ports; a node has at most
    /// [`MAX_SIGNALS`].
    pub signals: [Source; MAX_SIGNALS],
    /// What each control input reads, in the order of the ports; a node has at most
    /// [`MAX_CONTROLS`].
    pub controls: [Source; MAX_CONTROLS],
}

/// The most signal inputs an [`InputBlock`] names, such as the four inputs of a mixer.
pub const MAX_SIGNALS: usize = 4;

/// The most control inputs an [`InputBlock`] names, such as those of a six-band compressor.
pub const MAX_CONTROLS: usize = 35;

impl InputBlock {
    /// Returns a block of `frames` frames, with `signal` on every signal input and `control` on
    /// every control input.
    ///
    /// See [`InputBlock`] for an example.
    #[must_use]
    pub const fn new(frames: usize, signal: Source, control: Source) -> Self {
        Self {
            frames,
            signals: [signal; MAX_SIGNALS],
            controls: [control; MAX_CONTROLS],
        }
    }

    /// Returns this block with the signal input `index`, from 0, reading `source`.
    ///
    /// See [`InputBlock`] for an example of the like for a control input.
    #[must_use]
    pub const fn with_signal(mut self, index: usize, source: Source) -> Self {
        self.signals[index] = source;
        self
    }

    /// Returns this block with the control input `index`, from 0, reading `source`.
    ///
    /// See [`InputBlock`] for an example.
    #[must_use]
    pub const fn with_control(mut self, index: usize, source: Source) -> Self {
        self.controls[index] = source;
        self
    }
}

/// A script of blocks of every length from one frame to the largest block, with noise on the signal
/// inputs and the control inputs at `control`.
#[must_use]
pub(crate) fn standard_blocks(max_block: usize, control: Source) -> Vec<InputBlock> {
    let lengths = [
        max_block,
        1,
        17.min(max_block),
        (max_block / 2).max(1),
        64.min(max_block),
        3.min(max_block),
        max_block,
        max_block,
        7.min(max_block),
        max_block,
    ];
    lengths
        .into_iter()
        .map(|frames| InputBlock::new(frames, Source::Noise(0.5), control))
        .collect()
}

/// Returns blocks of sound and silence in turn, for [`idle_is_honest`](crate::idle_is_honest).
///
/// Three blocks of noise, `silent_blocks` blocks of silence, then both again, all of `block`
/// frames, with the control inputs silent. A node that rings out is skipped in the silence and
/// called again with sound.
///
/// # Examples
///
/// ```
/// use tutti_graph_contract::sound_between_silences;
///
/// let blocks = sound_between_silences(64, 10);
/// assert_eq!(blocks.len(), 2 * (3 + 10));
/// ```
#[must_use]
pub fn sound_between_silences(block: usize, silent_blocks: usize) -> Vec<InputBlock> {
    let step = |signal| InputBlock::new(block, signal, Source::Silence);
    let mut script = Vec::new();
    for _ in 0..2 {
        script.extend(vec![step(Source::Noise(0.5)); 3]);
        script.extend(vec![step(Source::Silence); silent_blocks]);
    }
    script
}

/// A port that is its own buffer, or one that is an input and the output in one.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Port<T, P> {
    Apart(T),
    InPlace(P),
}

/// The ports of a declaration, split by the shape.
pub(crate) struct Wiring {
    pub(crate) signals: Vec<Port<AudioInput, AudioInPlace>>,
    pub(crate) controls: Vec<AudioInput>,
    pub(crate) outputs: Vec<Port<AudioOutput, AudioInPlace>>,
    pub(crate) events: Vec<Port<EventInput, EventInPlace>>,
    pub(crate) event_outputs: Vec<Port<EventOutput, EventInPlace>>,
    /// The frames of the last call: what of an in-place port's buffer it left.
    pub(crate) frames: usize,
    /// Whether the last call was given an event.
    pub(crate) had_events: bool,
}

impl Wiring {
    /// The ports of `declaration`; panics when it does not fit `shape`.
    ///
    /// An in-place audio port is a signal input and an audio output: it is a signal after the
    /// audio inputs that carry sound, and an output after the audio outputs. An in-place event
    /// port is an event input and an event output, likewise after those.
    pub(crate) fn from_declaration(declaration: &Declaration, shape: Shape) -> Self {
        let inputs: Vec<_> = declaration.audio_inputs().iter().collect();
        let in_place: Vec<_> = declaration.audio_in_places().iter().collect();
        require_setup!(
            inputs.len() + in_place.len() == shape.signals + shape.controls,
            "the node declares {} audio inputs and in-place ports, the shape names {} signals and {} controls",
            inputs.len() + in_place.len(),
            shape.signals,
            shape.controls,
        );
        require_setup!(
            in_place.len() <= shape.signals,
            "an in-place port carries sound, and the shape names {} signals for {} of them",
            shape.signals,
            in_place.len(),
        );
        let (apart, controls) = inputs.split_at(shape.signals - in_place.len());
        require_setup!(
            shape.signals <= MAX_SIGNALS,
            "a step names at most {MAX_SIGNALS} signal inputs"
        );
        require_setup!(
            shape.controls <= MAX_CONTROLS,
            "a step names at most {MAX_CONTROLS} control inputs"
        );
        for (port, map) in controls {
            require_setup!(
                map.channels().count() == 1,
                "control input {port:?} is not mono",
            );
        }
        let event_in_place = declaration.event_in_places().iter().map(|(port, _)| port);
        Self {
            signals: apart
                .iter()
                .map(|&(port, _)| Port::Apart(port))
                .chain(in_place.iter().map(|&(port, _)| Port::InPlace(port)))
                .collect(),
            controls: controls.iter().map(|&(port, _)| port).collect(),
            outputs: declaration
                .audio_outputs()
                .iter()
                .map(|(port, _)| Port::Apart(port))
                .chain(in_place.iter().map(|&(port, _)| Port::InPlace(port)))
                .collect(),
            events: declaration
                .event_inputs()
                .iter()
                .map(|(port, _)| Port::Apart(port))
                .chain(event_in_place.clone().map(Port::InPlace))
                .collect(),
            event_outputs: declaration
                .event_outputs()
                .iter()
                .map(|(port, _)| Port::Apart(port))
                .chain(event_in_place.map(Port::InPlace))
                .collect(),
            frames: 0,
            had_events: false,
        }
    }

    /// Every input in declaration order, the in-place ports after the signals, with whether it
    /// is a control.
    pub(crate) fn inputs(
        &self,
    ) -> impl Iterator<Item = (Port<AudioInput, AudioInPlace>, bool)> + '_ {
        self.signals
            .iter()
            .map(|&port| (port, false))
            .chain(self.controls.iter().map(|&port| (Port::Apart(port), true)))
    }

    /// The planes of the output at `position` as the last call left them.
    pub(crate) fn planes<F: Float>(&self, rig: &mut NodeRig<F>, position: usize) -> Vec<Vec<F>> {
        match self.outputs[position] {
            Port::Apart(port) => rig.audio_output(port).iter().map(<[F]>::to_vec).collect(),
            Port::InPlace(port) => rig
                .audio_in_place(port)
                .as_planes()
                .iter()
                .map(|plane| plane[..self.frames].to_vec())
                .collect(),
        }
    }

    /// The planes of every output, one after the other.
    pub(crate) fn all_planes<F: Float>(&self, rig: &mut NodeRig<F>) -> Vec<Vec<F>> {
        (0..self.outputs.len())
            .flat_map(|position| self.planes(rig, position))
            .collect()
    }

    /// The events the last call left at the event output at `position`.
    pub(crate) fn events_at<F: Float>(
        &self,
        rig: &mut NodeRig<F>,
        position: usize,
    ) -> Vec<Timed<Ump>> {
        // Every offset is inside the call, which is no longer than the largest block.
        let frames = rig.config().max_block().samples();
        let slots = match self.event_outputs[position] {
            Port::Apart(port) => rig.event_output(port),
            Port::InPlace(port) => rig.event_in_place(port),
        };
        slots
            .events(frames)
            .iter()
            .map(|event| Timed {
                offset: event.offset,
                value: *event.value,
            })
            .collect()
    }

    /// Whether every sample of every output of the last call is finite.
    pub(crate) fn has_finite_outputs<F: Float>(&self, rig: &mut NodeRig<F>) -> bool {
        self.all_planes(rig)
            .iter()
            .flatten()
            .all(|&x| Into::<f64>::into(x).is_finite())
    }
}

/// Writes `frames` frames of `source` into `planes`, from the `frame0`th frame of the script.
pub(crate) fn fill<F: Float>(
    planes: &mut PlanesMut<'_, F>,
    source: Source,
    port: usize,
    frame0: u64,
    frames: usize,
) {
    for channel in 0..planes.channels().count() {
        let plane = planes.plane_mut(channel);
        for (at, sample) in plane.iter_mut().take(frames).enumerate() {
            let value = source.sample_at(port, channel, frame0 + at as u64);
            // `from_design` saturates an infinity to the largest finite value.
            *sample = if value.is_finite() {
                F::from_design(value)
            } else {
                F::from_f32(value as f32)
            };
        }
    }
}

fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// The top 53 bits of `x` as a number in `0..1`.
fn unit_interval(x: u64) -> f64 {
    (x >> 11) as f64 / (1u64 << 53) as f64
}
