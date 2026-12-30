//! Test nodes, all `f64`, all mono audio.

use tutti_graph::{
    AudioInput, AudioOutput, ChannelMap, Declaration, EventInput, EventOutput, FixedRate, Io,
    Latency, Node, PrepareContext, PrepareError, Processor, RelativeRate, Samples, Timed, Ump,
};

/// Source: `scale * (n + 1)` where `n` counts frames rendered by this processor (state).
pub(crate) struct Counter(pub(crate) f64);
struct CounterProcessor {
    scale: f64,
    frames_rendered: u64,
    out: AudioOutput,
}
impl Node<f64> for Counter {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(CounterProcessor {
                scale: self.0,
                frames_rendered: 0,
                out,
            }),
        ))
    }
}
impl Processor<f64> for CounterProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let (_, mut outputs) = io.audio();
        let mut output = outputs.get_mut(self.out);
        for x in output.plane_mut(0) {
            self.frames_rendered += 1;
            *x = self.scale * self.frames_rendered as f64;
        }
    }
}

/// Source: writes `output_frame() + i` into every sample.
pub(crate) struct FrameStamp;
struct FrameStampProcessor(AudioOutput);
impl Node<f64> for FrameStamp {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        Ok((declaration, Box::new(FrameStampProcessor(out))))
    }
}
impl Processor<f64> for FrameStampProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let f = io.output_frame().get() as f64;
        let (_, mut outputs) = io.audio();
        let mut output = outputs.get_mut(self.0);
        for (i, x) in output.plane_mut(0).iter_mut().enumerate() {
            *x = f + i as f64;
        }
    }
}

/// `y = g * x`, no latency.
pub(crate) struct Gain(pub(crate) f64);
struct GainProcessor {
    gain: f64,
    input: AudioInput,
    output: AudioOutput,
}
impl Node<f64> for Gain {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let input = declaration.audio_input(ChannelMap::MONO);
        let output = declaration.audio_output(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(GainProcessor {
                gain: self.0,
                input,
                output,
            }),
        ))
    }
}
impl Processor<f64> for GainProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut block = io.audio_block(self.input, self.output);
        let (input, mut out) = block.split();
        for (y, x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            *y = self.gain * *x;
        }
    }
}

/// Delays by exactly `l` frames and states latency `l`.
pub(crate) struct LatencyDelay(pub(crate) usize);
struct LatencyProcessor {
    ring: Vec<f64>,
    position: usize,
    input: AudioInput,
    output: AudioOutput,
}
impl Node<f64> for LatencyDelay {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        declaration.set_latency(Latency::new(Samples::new(self.0)).unwrap());
        let input = declaration.audio_input(ChannelMap::MONO);
        let output = declaration.audio_output(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(LatencyProcessor {
                ring: vec![0.0; self.0],
                position: 0,
                input,
                output,
            }),
        ))
    }
}
impl Processor<f64> for LatencyProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut block = io.audio_block(self.input, self.output);
        let (input, mut out) = block.split();
        let len = self.ring.len();
        for (y, x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            *y = self.ring[self.position];
            self.ring[self.position] = *x;
            self.position = (self.position + 1) % len;
        }
    }
}

/// A node that panics on its `n`th call (0-based) and passes its input before that.
pub(crate) struct PanicAt(pub(crate) u32);
struct PanicProcessor {
    panics_after: u32,
    calls: u32,
    input: AudioInput,
    output: AudioOutput,
}
impl Node<f64> for PanicAt {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let input = declaration.audio_input(ChannelMap::MONO);
        let output = declaration.audio_output(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(PanicProcessor {
                panics_after: self.0,
                calls: 0,
                input,
                output,
            }),
        ))
    }
}
impl Processor<f64> for PanicProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut block = io.audio_block(self.input, self.output);
        let (input, mut out) = block.split();
        for (y, x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            *y = *x;
        }
        self.calls += 1;
        if self.calls > self.panics_after {
            panic!("test node panics");
        }
    }
}

pub(crate) fn tagged_note_on(tag: u32) -> Ump {
    Ump::from_words(&[0x2090_0000 | (tag & 0xffff)]).unwrap()
}

/// Emits one event at `offset` in every block that has the frame.
pub(crate) struct OncePerBlockSource(pub(crate) usize);
struct EventSourceProcessor {
    offset: usize,
    block: u32,
    output: EventOutput,
}
impl Node<f64> for OncePerBlockSource {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let output = declaration.event_output(FixedRate::new(8).unwrap());
        Ok((
            declaration,
            Box::new(EventSourceProcessor {
                offset: self.0,
                block: 0,
                output,
            }),
        ))
    }
}
impl Processor<f64> for EventSourceProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let frames = io.block_frames().get();
        self.block += 1;
        if self.offset < frames {
            let _ = io.event_output(self.output).push(Timed {
                offset: Samples::new(self.offset),
                value: tagged_note_on(self.block),
            });
        }
    }
}

/// Passes events through, `l` frames later; states latency `l`. Its output's rate is its input's.
pub(crate) struct EventLatency(pub(crate) usize);
struct EventLatencyProcessor {
    latency: usize,
    pending: Vec<Timed<Ump>>,
    input: EventInput,
    output: EventOutput,
}
impl Node<f64> for EventLatency {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        declaration.set_latency(Latency::new(Samples::new(self.0)).unwrap());
        let input = declaration.event_input();
        // It passes every event on, so its rate is its input's.
        let output =
            declaration.event_output(RelativeRate::new(FixedRate::ZERO).with_term(input, 1));
        Ok((
            declaration,
            Box::new(EventLatencyProcessor {
                latency: self.0,
                pending: Vec::with_capacity(64),
                input,
                output,
            }),
        ))
    }
}
impl Processor<f64> for EventLatencyProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let n = io.block_frames().get();
        for e in io.event_input(self.input).iter() {
            self.pending.push(Timed {
                offset: Samples::new(e.offset.get() + self.latency),
                value: *e.value,
            });
        }
        let mut out = io.event_output(self.output);
        let ready = self
            .pending
            .iter()
            .take_while(|e| e.offset.get() < n)
            .count();
        for e in &self.pending[..ready] {
            let _ = out.push(*e);
        }
        self.pending.drain(..ready);
        for e in self.pending.iter_mut() {
            e.offset = Samples::new(e.offset.get() - n);
        }
    }
}

/// Event input to audio output: a 1.0 impulse at each event's offset (summed), else 0.
pub(crate) struct EventToAudio;
struct EventToAudioProcessor {
    input: EventInput,
    output: AudioOutput,
}
impl Node<f64> for EventToAudio {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let input = declaration.event_input();
        let output = declaration.audio_output(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(EventToAudioProcessor { input, output }),
        ))
    }
}
impl Processor<f64> for EventToAudioProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        {
            let (_, mut outputs) = io.audio();
            outputs.get_mut(self.output).plane_mut(0).fill(0.0);
        }
        let offsets: [usize; 16] = {
            let mut a = [usize::MAX; 16];
            for (k, e) in io.event_input(self.input).iter().take(16).enumerate() {
                a[k] = e.offset.get();
            }
            a
        };
        let (_, mut outputs) = io.audio();
        let mut output = outputs.get_mut(self.output);
        for off in offsets {
            if off != usize::MAX {
                output.plane_mut(0)[off] += 1.0;
            }
        }
    }
}

/// The threads that ran a `Meeting`'s tasks.
pub(crate) type Threads =
    std::sync::Arc<std::sync::Mutex<std::collections::HashSet<std::thread::ThreadId>>>;

/// The most turns a `Meeting` waits: it only guards a hang.
const MEETING_TURNS: usize = 10_000_000;

/// A source that records the thread that runs it, then yields until two distinct threads have run tasks of the same
/// shared set, so a block finishes only if another thread joins it.
pub(crate) struct Meeting(pub(crate) Threads);
struct MeetingProcessor(Threads, AudioOutput);
impl Node<f64> for Meeting {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let output = declaration.audio_output(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(MeetingProcessor(self.0.clone(), output)),
        ))
    }
}
impl Processor<f64> for MeetingProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.0.lock().unwrap().insert(std::thread::current().id());
        for _ in 0..MEETING_TURNS {
            if self.0.lock().unwrap().len() >= 2 {
                break;
            }
            std::thread::yield_now();
        }
        let (_, mut output) = io.audio();
        output.get_mut(self.1).plane_mut(0).fill(1.0);
    }
}

/// A sloppy stereo source. Its first call writes `2.0` into every frame; a later one writes `1.0`
/// into the first half of the left plane and leaves the rest as it found it. The rule is that a
/// node writes every frame of every output.
pub(crate) struct Sloppy;
struct SloppyProcessor {
    out: AudioOutput,
    called: bool,
}
impl Node<f64> for Sloppy {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::STEREO);
        let called = false;
        Ok((declaration, Box::new(SloppyProcessor { out, called })))
    }
}
impl Processor<f64> for SloppyProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let (_, mut outputs) = io.audio();
        let mut out = outputs.get_mut(self.out);
        if self.called {
            let plane = out.plane_mut(0);
            let half = plane.len() / 2;
            plane[..half].fill(1.0);
        } else {
            out.plane_mut(0).fill(2.0);
            out.plane_mut(1).fill(2.0);
        }
        self.called = true;
    }
}

// ---------------------------------------------------------------- silence and idling

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// A count of calls of a processor, shared with the test: an atomic the processor adds to.
#[derive(Clone, Default)]
pub(crate) struct Calls(pub(crate) Arc<AtomicU64>);
impl Calls {
    pub(crate) fn new() -> Self {
        Self::default()
    }
    pub(crate) fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
    fn bump(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// Source with no input: `scale * (output_frame + i + 1)` in the blocks whose bit of `pattern` is set (block `k` is bit `k % 64`
/// of the calls so far), and a marked-silent, unwritten output in the others. It never reports idle.
pub(crate) struct Gated {
    pub(crate) scale: f64,
    pub(crate) pattern: u64,
    pub(crate) calls: Calls,
}
struct GatedProcessor {
    scale: f64,
    pattern: u64,
    block: u64,
    calls: Calls,
    out: AudioOutput,
}
impl Node<f64> for Gated {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(GatedProcessor {
                scale: self.scale,
                pattern: self.pattern,
                block: 0,
                calls: self.calls.clone(),
                out,
            }),
        ))
    }
}
impl Processor<f64> for GatedProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.calls.bump();
        let on = (self.pattern >> (self.block % 64)) & 1 == 1;
        self.block += 1;
        if !on {
            io.silence_audio_output(self.out);
            return;
        }
        let f = io.output_frame().get() as f64;
        let (_, mut outputs) = io.audio();
        for (i, x) in outputs
            .get_mut(self.out)
            .plane_mut(0)
            .iter_mut()
            .enumerate()
        {
            *x = self.scale * (f + i as f64 + 1.0);
        }
    }
}

/// Source that writes `-0.0` in every sample.
pub(crate) struct NegativeZero;
struct NegativeZeroProcessor(AudioOutput);
impl Node<f64> for NegativeZero {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        Ok((declaration, Box::new(NegativeZeroProcessor(out))))
    }
}
impl Processor<f64> for NegativeZeroProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let (_, mut outputs) = io.audio();
        outputs.get_mut(self.0).plane_mut(0).fill(-0.0);
    }
}

/// Source that marks its output silent in every block and writes nothing.
pub(crate) struct AlwaysSilent(pub(crate) Calls);
struct AlwaysSilentProcessor(AudioOutput, Calls);
impl Node<f64> for AlwaysSilent {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(AlwaysSilentProcessor(out, self.0.clone())),
        ))
    }
}
impl Processor<f64> for AlwaysSilentProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.1.bump();
        io.silence_audio_output(self.0);
    }
}

/// A source with no input that writes `scale * (output_frame + i + 1)` and never marks or idles, and counts its calls.
pub(crate) struct CountedSource {
    pub(crate) scale: f64,
    pub(crate) calls: Calls,
}
struct CountedSourceProcessor(f64, Calls, AudioOutput);
impl Node<f64> for CountedSource {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(CountedSourceProcessor(self.scale, self.calls.clone(), out)),
        ))
    }
}
impl Processor<f64> for CountedSourceProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.1.bump();
        let f = io.output_frame().get() as f64;
        let (_, mut outputs) = io.audio();
        for (i, x) in outputs.get_mut(self.2).plane_mut(0).iter_mut().enumerate() {
            *x = self.0 * (f + i as f64 + 1.0);
        }
    }
}

/// `y = g * x`, silent in and silent out: with a silent input it marks its output silent, writes nothing and reports idle.
/// `work` extra multiply-adds a sample stand for a heavy effect.
pub(crate) struct IdleGain {
    pub(crate) gain: f64,
    pub(crate) work: usize,
    pub(crate) calls: Calls,
    /// Whether a silent input is answered at once (marked output, no work). A node that is not told, or ignores what it is
    /// told, does its work on the zeros it reads and only reports idle.
    pub(crate) early_out: bool,
    /// Whether the node tells the graph it idles. A node that never does is called in every block, and renders the same bits.
    pub(crate) reports_idle: bool,
}
struct IdleGainProcessor {
    gain: f64,
    work: usize,
    early_out: bool,
    reports_idle: bool,
    calls: Calls,
    input: AudioInput,
    output: AudioOutput,
}
impl Node<f64> for IdleGain {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let input = declaration.audio_input(ChannelMap::MONO);
        let output = declaration.audio_output(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(IdleGainProcessor {
                gain: self.gain,
                work: self.work,
                early_out: self.early_out,
                reports_idle: self.reports_idle,
                calls: self.calls.clone(),
                input,
                output,
            }),
        ))
    }
}
impl Processor<f64> for IdleGainProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.calls.bump();
        let silent = io.audio_input_is_silent(self.input);
        if silent && self.early_out {
            io.silence_audio_output(self.output);
            if self.reports_idle {
                io.report_idle();
            }
            return;
        }
        let mut block = io.audio_block(self.input, self.output);
        let (input, mut out) = block.split();
        for (y, x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            let mut accumulator = *x;
            for _ in 0..self.work {
                accumulator = std::hint::black_box(accumulator * 0.999_999 + 1e-9);
            }
            // `work` only costs time: the result is `g * x` exactly
            let _ = accumulator;
            *y = self.gain * *x;
        }
        if silent && self.reports_idle {
            io.report_idle();
        }
    }
}

/// A one-pole filter `z = b x + a z`, `y = z`, that reports idle only once `z` is exactly `+0.0` and its input is silent.
pub(crate) struct IdlePole {
    pub(crate) a: f64,
    pub(crate) b: f64,
    pub(crate) calls: Calls,
    /// Whether the node tells the graph it idles.
    pub(crate) reports_idle: bool,
}
struct IdlePoleProcessor {
    a: f64,
    b: f64,
    z: f64,
    reports_idle: bool,
    calls: Calls,
    input: AudioInput,
    output: AudioOutput,
}
impl Node<f64> for IdlePole {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let input = declaration.audio_input(ChannelMap::MONO);
        let output = declaration.audio_output(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(IdlePoleProcessor {
                a: self.a,
                b: self.b,
                z: 0.0,
                reports_idle: self.reports_idle,
                calls: self.calls.clone(),
                input,
                output,
            }),
        ))
    }
}
impl Processor<f64> for IdlePoleProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.calls.bump();
        let silent = io.audio_input_is_silent(self.input);
        if silent && self.z.to_bits() == 0 {
            io.silence_audio_output(self.output);
            if self.reports_idle {
                io.report_idle();
            }
            return;
        }
        let mut block = io.audio_block(self.input, self.output);
        let (input, mut out) = block.split();
        for (y, x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            self.z = self.b * *x + self.a * self.z;
            *y = self.z;
        }
        if silent && self.z.to_bits() == 0 && self.reports_idle {
            io.report_idle();
        }
    }
}

/// A fixed delay of `len` frames with no declared latency (a delay effect): `y[t] = x[t - len]`, zero before. It idles once
/// its last `len` input frames were all zero, because its ring then holds only zeros.
pub(crate) struct IdleDelayEffect {
    pub(crate) len: usize,
    pub(crate) calls: Calls,
    /// Whether the node tells the graph it idles.
    pub(crate) reports_idle: bool,
}
struct IdleDelayEffectProcessor {
    reports_idle: bool,
    ring: Vec<f64>,
    position: usize,
    /// How many of the latest input frames, up to `len`, were zero in a row.
    zeros: usize,
    calls: Calls,
    input: AudioInput,
    output: AudioOutput,
}
impl Node<f64> for IdleDelayEffect {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let input = declaration.audio_input(ChannelMap::MONO);
        let output = declaration.audio_output(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(IdleDelayEffectProcessor {
                reports_idle: self.reports_idle,
                ring: vec![0.0; self.len],
                position: 0,
                zeros: self.len,
                calls: self.calls.clone(),
                input,
                output,
            }),
        ))
    }
}
impl Processor<f64> for IdleDelayEffectProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.calls.bump();
        let len = self.ring.len();
        let silent = io.audio_input_is_silent(self.input);
        if silent && self.zeros >= len {
            io.silence_audio_output(self.output);
            if self.reports_idle {
                io.report_idle();
            }
            return;
        }
        let mut block = io.audio_block(self.input, self.output);
        let (input, mut out) = block.split();
        for (y, x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            *y = self.ring[self.position];
            self.ring[self.position] = *x;
            self.position = (self.position + 1) % len;
            self.zeros = if x.to_bits() == 0 {
                (self.zeros + 1).min(len)
            } else {
                0
            };
        }
        if self.zeros >= len && self.reports_idle {
            io.report_idle();
        }
    }
}

/// A synth: an event at offset `k` of a block starts a ramp `1, 2, .., 64` at the output frame `u` of the event, over the
/// frames `u .. u + 64`; a second event restarts it. With no ramp it marks its output silent and idles. It keeps time by
/// `output_frame`, so a skipped block costs it nothing.
pub(crate) struct IdleSynth {
    pub(crate) calls: Calls,
    /// Whether the node tells the graph it idles.
    pub(crate) reports_idle: bool,
}
struct IdleSynthProcessor {
    calls: Calls,
    reports_idle: bool,
    start: Option<u64>,
    input: EventInput,
    output: AudioOutput,
}
pub(crate) const RAMP: u64 = 64;
impl Node<f64> for IdleSynth {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let input = declaration.event_input();
        let output = declaration.audio_output(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(IdleSynthProcessor {
                calls: self.calls.clone(),
                reports_idle: self.reports_idle,
                start: None,
                input,
                output,
            }),
        ))
    }
}
impl Processor<f64> for IdleSynthProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.calls.bump();
        let f = io.output_frame().get();
        let n = io.block_frames().get() as u64;
        let mut offsets = [usize::MAX; 16];
        for (k, e) in io.event_input(self.input).iter().take(16).enumerate() {
            offsets[k] = e.offset.get();
        }
        let active = self.start.is_some_and(|s| s + RAMP > f);
        if !active && offsets[0] == usize::MAX {
            self.start = None;
            io.silence_audio_output(self.output);
            if self.reports_idle {
                io.report_idle();
            }
            return;
        }
        let mut next = 0;
        let (_, mut outputs) = io.audio();
        for (i, y) in outputs
            .get_mut(self.output)
            .plane_mut(0)
            .iter_mut()
            .enumerate()
        {
            while next < offsets.len() && offsets[next] == i {
                self.start = Some(f + i as u64);
                next += 1;
            }
            let u = f + i as u64;
            *y = match self.start {
                Some(s) if u < s + RAMP => (u - s + 1) as f64,
                _ => 0.0,
            };
        }
        if self.start.is_none_or(|s| s + RAMP <= f + n) {
            self.start = None;
            if self.reports_idle {
                io.report_idle();
            }
        }
    }
}

/// Emits one event at `offset` in the blocks whose bit of `pattern` is set, none in the others. It never idles.
pub(crate) struct PatternedEventSource {
    pub(crate) pattern: u64,
    pub(crate) offset: usize,
    pub(crate) calls: Calls,
}
struct EventAtProcessor {
    pattern: u64,
    offset: usize,
    block: u64,
    calls: Calls,
    output: EventOutput,
}
impl Node<f64> for PatternedEventSource {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let output = declaration.event_output(FixedRate::new(8).unwrap());
        Ok((
            declaration,
            Box::new(EventAtProcessor {
                pattern: self.pattern,
                offset: self.offset,
                block: 0,
                calls: self.calls.clone(),
                output,
            }),
        ))
    }
}
impl Processor<f64> for EventAtProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.calls.bump();
        let on = (self.pattern >> (self.block % 64)) & 1 == 1;
        self.block += 1;
        if on && self.offset < io.block_frames().get() {
            let _ = io.event_output(self.output).push(Timed {
                offset: Samples::new(self.offset),
                value: tagged_note_on(self.block as u32),
            });
        }
    }
}

// ---------------------------------------------------------------- in-place nodes

/// `x := g * x` in place, over an in-place audio port.
pub(crate) struct InPlaceGain(pub(crate) f64);
struct InPlaceGainProcessor {
    gain: f64,
    port: tutti_graph::AudioInPlace,
}
impl Node<f64> for InPlaceGain {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let port = declaration.audio_in_place(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(InPlaceGainProcessor { gain: self.0, port }),
        ))
    }
}
impl Processor<f64> for InPlaceGainProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut buffer = io.audio_in_place(self.port);
        for x in buffer.plane_mut(0) {
            *x *= self.gain;
        }
    }
}

/// `x := g * x` in place that, with a silent input, does no work and reports idle.
pub(crate) struct IdleInPlaceGain {
    pub(crate) gain: f64,
    pub(crate) calls: Calls,
}
struct IdleInPlaceGainProcessor {
    gain: f64,
    calls: Calls,
    port: tutti_graph::AudioInPlace,
}
impl Node<f64> for IdleInPlaceGain {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let port = declaration.audio_in_place(ChannelMap::MONO);
        Ok((
            declaration,
            Box::new(IdleInPlaceGainProcessor {
                gain: self.gain,
                calls: self.calls.clone(),
                port,
            }),
        ))
    }
}
impl Processor<f64> for IdleInPlaceGainProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.calls.bump();
        if io.audio_in_place_is_silent(self.port) {
            io.report_idle();
            return;
        }
        let mut buffer = io.audio_in_place(self.port);
        for x in buffer.plane_mut(0) {
            *x *= self.gain;
        }
    }
}

/// Adds `semitones` to the note of every event that passes, in place, at the same offsets.
pub(crate) struct Transpose(pub(crate) i32);
struct TransposeProcessor {
    semitones: i32,
    port: tutti_graph::EventInPlace,
}
impl Node<f64> for Transpose {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let port = declaration.event_in_place(FixedRate::new(0).unwrap());
        Ok((
            declaration,
            Box::new(TransposeProcessor {
                semitones: self.0,
                port,
            }),
        ))
    }
}
impl Processor<f64> for TransposeProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let shift = i64::from(self.semitones) << 8;
        io.event_in_place(self.port).values_mut().for_each(|value| {
            let word = value.words()[0];
            *value = Ump::from_words(&[(i64::from(word) + shift) as u32]).unwrap();
        });
    }
}

/// Keeps the events whose note is at least `min`, in place.
pub(crate) struct KeepNotesFrom(pub(crate) u32);
struct KeepFromProcessor {
    min: u32,
    port: tutti_graph::EventInPlace,
}
impl Node<f64> for KeepNotesFrom {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let port = declaration.event_in_place(FixedRate::new(0).unwrap());
        Ok((
            declaration,
            Box::new(KeepFromProcessor { min: self.0, port }),
        ))
    }
}
impl Processor<f64> for KeepFromProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let min = self.min;
        io.event_in_place(self.port)
            .retain(|event| (event.value.words()[0] >> 8) & 0xff >= min);
    }
}

/// The word of a note-on of `note` with velocity `velocity`.
pub(crate) fn note_on_word(note: u32, velocity: u32) -> u32 {
    0x2090_0000 | (note << 8) | velocity
}

/// Emits the events of its list whose offset is inside the block, in every block. Capacity 8.
pub(crate) struct EventList(pub(crate) Vec<(usize, u32)>);
struct EventListProcessor {
    list: Vec<(usize, u32)>,
    output: EventOutput,
}
impl Node<f64> for EventList {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let output = declaration.event_output(FixedRate::new(8).unwrap());
        Ok((
            declaration,
            Box::new(EventListProcessor {
                list: self.0.clone(),
                output,
            }),
        ))
    }
}
impl Processor<f64> for EventListProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let frames = io.block_frames().get();
        let mut out = io.event_output(self.output);
        for &(offset, word) in &self.list {
            if offset < frames {
                let _ = out.push(Timed {
                    offset: Samples::new(offset),
                    value: Ump::from_words(&[word]).unwrap(),
                });
            }
        }
    }
}

/// A true source: emits `count` events in every block, spread over its frames in order, tagged by their place. Its rate is the
/// absolute `count` in any window of the largest block, so it is honest when the blocks are the largest.
pub(crate) struct Burst(pub(crate) usize);
struct BurstProcessor {
    count: usize,
    output: EventOutput,
}
impl Node<f64> for Burst {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let output = declaration.event_output(FixedRate::new(self.0 as u32).unwrap());
        Ok((
            declaration,
            Box::new(BurstProcessor {
                count: self.0,
                output,
            }),
        ))
    }
}
impl Processor<f64> for BurstProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let frames = io.block_frames().get();
        let mut out = io.event_output(self.output);
        for i in 0..self.count {
            let _ = out.push(Timed {
                offset: Samples::new(i * frames / self.count),
                value: Ump::from_words(&[note_on_word(
                    30 + (i % 90) as u32,
                    1 + (i / 90) as u32 % 100,
                )])
                .unwrap(),
            });
        }
    }
}

/// An ordinary node, not an in-place port: for each event in, `copies` events out at its offset, the `i`th a note `i` velocity
/// steps above the one in. Its output's rate is `copies` times its input's: the relative rate `a = copies`, `b = 0`.
pub(crate) struct Chord(pub(crate) u32);
struct ChordProcessor {
    copies: u32,
    /// The events of the block, made with room for 4096 so the audio thread allocates nothing.
    scratch: Vec<Timed<Ump>>,
    input: EventInput,
    output: EventOutput,
}
impl Node<f64> for Chord {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let input = declaration.event_input();
        let output =
            declaration.event_output(RelativeRate::new(FixedRate::ZERO).with_term(input, self.0));
        Ok((
            declaration,
            Box::new(ChordProcessor {
                copies: self.0,
                scratch: Vec::with_capacity(4096),
                input,
                output,
            }),
        ))
    }
}
impl Processor<f64> for ChordProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        // The input's events are copied out first, so the input and output views are not alive together.
        self.scratch.clear();
        for event in io.event_input(self.input).iter() {
            if self.scratch.len() < self.scratch.capacity() {
                self.scratch.push(Timed {
                    offset: event.offset,
                    value: *event.value,
                });
            }
        }
        let mut out = io.event_output(self.output);
        for event in &self.scratch {
            for step in 0..self.copies {
                let word = event.value.words()[0].wrapping_add(step);
                let _ = out.push(Timed {
                    offset: event.offset,
                    value: Ump::from_words(&[word]).unwrap(),
                });
            }
        }
    }
}

/// Two event inputs merged into one output, in offset order: the output's rate is the sum of its two inputs' rates, the
/// relative rate `b = 0` with a term `1 ×` for each input.
pub(crate) struct Merge;
struct MergeProcessor {
    scratch: Vec<Timed<Ump>>,
    inputs: [EventInput; 2],
    output: EventOutput,
}
impl Node<f64> for Merge {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let first = declaration.event_input();
        let second = declaration.event_input();
        let inputs = [first, second];
        let output = declaration.event_output(
            RelativeRate::new(FixedRate::ZERO)
                .with_term(first, 1)
                .with_term(second, 1),
        );
        Ok((
            declaration,
            Box::new(MergeProcessor {
                scratch: Vec::with_capacity(4096),
                inputs,
                output,
            }),
        ))
    }
}
impl Processor<f64> for MergeProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.scratch.clear();
        for input in self.inputs {
            for event in io.event_input(input).iter() {
                if self.scratch.len() < self.scratch.capacity() {
                    self.scratch.push(Timed {
                        offset: event.offset,
                        value: *event.value,
                    });
                }
            }
        }
        self.scratch.sort_by_key(|event| event.offset);
        let mut out = io.event_output(self.output);
        for event in &self.scratch {
            let _ = out.push(*event);
        }
    }
}

/// An in-place event port that adds up to `added` events in any window and edits nothing: only its declared rate matters.
pub(crate) struct Adder(pub(crate) u32);
struct AdderProcessor;
impl Node<f64> for Adder {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        declaration.event_in_place(FixedRate::new(self.0).unwrap());
        Ok((declaration, Box::new(AdderProcessor)))
    }
}
impl Processor<f64> for AdderProcessor {
    fn process(&mut self, _: &mut Io<'_, '_, f64>) {}
}

/// A node that breaks its declared rate: its output is relative (`a = 1`, `b = 0`) and it pushes two events for each event in.
pub(crate) struct Greedy;
struct GreedyProcessor {
    scratch: Vec<Timed<Ump>>,
    input: EventInput,
    output: EventOutput,
}
impl Node<f64> for Greedy {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let input = declaration.event_input();
        let output =
            declaration.event_output(RelativeRate::new(FixedRate::ZERO).with_term(input, 1));
        Ok((
            declaration,
            Box::new(GreedyProcessor {
                scratch: Vec::with_capacity(4096),
                input,
                output,
            }),
        ))
    }
}
impl Processor<f64> for GreedyProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.scratch.clear();
        for event in io.event_input(self.input).iter() {
            if self.scratch.len() < self.scratch.capacity() {
                self.scratch.push(Timed {
                    offset: event.offset,
                    value: *event.value,
                });
            }
        }
        let mut out = io.event_output(self.output);
        for event in &self.scratch {
            // Twice each: the second of a pair is past the rate when the block is full.
            let _ = out.push(*event);
            let _ = out.push(*event);
        }
    }
}

/// An in-place event port that adds one event in any window and pushes three extra events at the end of each block.
pub(crate) struct Overadd;
struct OveraddProcessor(tutti_graph::EventInPlace);
impl Node<f64> for Overadd {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let port = declaration.event_in_place(FixedRate::new(1).unwrap());
        Ok((declaration, Box::new(OveraddProcessor(port))))
    }
}
impl Processor<f64> for OveraddProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let last = Samples::new(io.block_frames().get() - 1);
        let mut port = io.event_in_place(self.0);
        for step in 0..3 {
            let _ = port.push(Timed {
                offset: last,
                value: tagged_note_on(0x7000 + step),
            });
        }
    }
}

/// What a recorder saw: the frame (the block's output frame and the offset) and the first word of each event.
pub(crate) type EventLog = std::sync::Arc<std::sync::Mutex<Vec<(u64, u32)>>>;

/// A new log with room for many events, so that recording allocates nothing.
pub(crate) fn event_log() -> EventLog {
    let log = EventLog::new(std::sync::Mutex::new(Vec::with_capacity(1 << 16)));
    // On macOS std's lock allocates when it is first taken, so it is taken here, off the audio thread.
    drop(log.lock().unwrap());
    log
}

/// Records every event at its event input.
pub(crate) struct Recorder(pub(crate) EventLog);
struct RecorderProcessor {
    log: EventLog,
    input: EventInput,
}
impl Node<f64> for Recorder {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let input = declaration.event_input();
        Ok((
            declaration,
            Box::new(RecorderProcessor {
                log: self.0.clone(),
                input,
            }),
        ))
    }
}
impl Processor<f64> for RecorderProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let base = io.output_frame().get();
        let mut log = self.log.lock().unwrap();
        for e in io.event_input(self.input).iter() {
            if log.len() < log.capacity() {
                log.push((base + e.offset.get() as u64, e.value.words()[0]));
            }
        }
    }
}

/// Records every event at its event input with the frame rendered when it came: the node counts
/// the frames of its blocks from `first`, the frame of its first block.
pub(crate) struct RenderedRecorder(pub(crate) EventLog, pub(crate) u64);
struct RenderedRecorderProcessor {
    log: EventLog,
    frame: u64,
    input: EventInput,
}
impl Node<f64> for RenderedRecorder {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let input = declaration.event_input();
        Ok((
            declaration,
            Box::new(RenderedRecorderProcessor {
                log: self.0.clone(),
                frame: self.1,
                input,
            }),
        ))
    }
}
impl Processor<f64> for RenderedRecorderProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut log = self.log.lock().unwrap();
        for e in io.event_input(self.input).iter() {
            if log.len() < log.capacity() {
                log.push((self.frame + e.offset.get() as u64, e.value.words()[0]));
            }
        }
        self.frame += io.block_frames().get() as u64;
    }
}

/// An in-place event port that adds none and edits nothing.
pub(crate) struct PassThroughPort;
struct NarrowProcessor;
impl Node<f64> for PassThroughPort {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        declaration.event_in_place(FixedRate::new(0).unwrap());
        Ok((declaration, Box::new(NarrowProcessor)))
    }
}
impl Processor<f64> for NarrowProcessor {
    fn process(&mut self, _: &mut Io<'_, '_, f64>) {}
}

/// A stereo source: channel 0 is the frame number, channel 1 its negative.
pub(crate) struct StereoSource;
struct PairProcessor(AudioOutput);
impl Node<f64> for StereoSource {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::STEREO);
        Ok((declaration, Box::new(PairProcessor(out))))
    }
}
impl Processor<f64> for PairProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let f = io.output_frame().get() as f64;
        let (_, mut outputs) = io.audio();
        let mut output = outputs.get_mut(self.0);
        for (i, x) in output.plane_mut(0).iter_mut().enumerate() {
            *x = f + i as f64;
        }
        for (i, x) in output.plane_mut(1).iter_mut().enumerate() {
            *x = -(f + i as f64);
        }
    }
}

/// An event on every frame that is a multiple of 20, tagged by the frame number, so the events do not depend on how the
/// frames are cut into blocks.
pub(crate) struct EveryTwentieth;
struct EveryTwentiethProcessor(EventOutput);
impl Node<f64> for EveryTwentieth {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let output = declaration.event_output(FixedRate::new(8).unwrap());
        Ok((declaration, Box::new(EveryTwentiethProcessor(output))))
    }
}
impl Processor<f64> for EveryTwentiethProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let f = io.output_frame().get();
        let frames = io.block_frames().get();
        let mut out = io.event_output(self.0);
        for i in 0..frames {
            if (f + i as u64).is_multiple_of(20) {
                let _ = out.push(Timed {
                    offset: Samples::new(i),
                    value: tagged_note_on(((f + i as u64) % 1000) as u32),
                });
            }
        }
    }
}

/// Where a source puts its `kappa` events in each window of `mu` frames, by absolute frame.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Pattern {
    /// One event every `mu / kappa` frames.
    Spread,
    /// All `kappa` events at the frames that are `phase` past a multiple of `mu`.
    Bunched(usize),
}

impl Pattern {
    /// The events at absolute frame `t`.
    pub(crate) fn events_at(self, t: u64, kappa: usize, mu: usize) -> usize {
        match self {
            Self::Spread => usize::from(t.is_multiple_of((mu / kappa) as u64)),
            Self::Bunched(phase) => {
                if t % mu as u64 == phase as u64 {
                    kappa
                } else {
                    0
                }
            }
        }
    }
}

/// An honest source: exactly `kappa` events in every window of `mu` frames, wherever the blocks fall, each tagged by the
/// frame it is at.
pub(crate) struct RateSource {
    pub(crate) kappa: usize,
    pub(crate) pattern: Pattern,
}
struct RateSourceProcessor {
    kappa: usize,
    max_block: usize,
    pattern: Pattern,
    frame: u64,
    out: EventOutput,
}
impl Node<f64> for RateSource {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.event_output(FixedRate::new(self.kappa as u32).unwrap());
        Ok((
            declaration,
            Box::new(RateSourceProcessor {
                kappa: self.kappa,
                max_block: cx.config().max_block().get(),
                pattern: self.pattern,
                frame: 0,
                out,
            }),
        ))
    }
}
impl Processor<f64> for RateSourceProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let n = io.block_frames().get();
        let mut out = io.event_output(self.out);
        for offset in 0..n {
            let t = self.frame + offset as u64;
            for _ in 0..self.pattern.events_at(t, self.kappa, self.max_block) {
                let _ = out.push(Timed {
                    offset: Samples::new(offset),
                    value: tagged_note_on(t as u32),
                });
            }
        }
        self.frame += n as u64;
    }
}

/// A source that pushes `kappa` events at the start of each block: of its first `bursts` blocks, or of every block when
/// `bursts` is `None`.
pub(crate) struct StartBursts {
    pub(crate) kappa: usize,
    pub(crate) bursts: Option<u32>,
}
struct BurstsProcessor {
    kappa: usize,
    bursts: Option<u32>,
    block: u32,
    out: EventOutput,
}
impl Node<f64> for StartBursts {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.event_output(FixedRate::new(self.kappa as u32).unwrap());
        Ok((
            declaration,
            Box::new(BurstsProcessor {
                kappa: self.kappa,
                bursts: self.bursts,
                block: 0,
                out,
            }),
        ))
    }
}
impl Processor<f64> for BurstsProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut out = io.event_output(self.out);
        if self.bursts.is_none_or(|bursts| self.block < bursts) {
            for i in 0..self.kappa {
                let _ = out.push(Timed {
                    offset: Samples::ZERO,
                    value: tagged_note_on(self.block * 100 + i as u32),
                });
            }
        }
        self.block += 1;
    }
}
