//! Test nodes, all `f64`, all mono audio.

use tutti_graph::{
    AudioInput, AudioOutput, ChannelMap, Declaration, EventInput, EventOutput, FixedRate, Io,
    Latency, Node, PrepareError, Processor, RelativeRate, RenderConfig, Samples, Timed, Ump,
};

fn decl_err(e: impl Into<PrepareError>) -> PrepareError {
    e.into()
}

/// Source: `scale * (n + 1)` where `n` counts frames rendered by this processor (state).
pub(crate) struct Counter(pub(crate) f64);
struct CounterP {
    scale: f64,
    n: u64,
    out: AudioOutput,
}
impl Node<f64> for Counter {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [out] = d.audio_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(CounterP {
                scale: self.0,
                n: 0,
                out,
            }),
        ))
    }
}
impl Processor<f64> for CounterP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let (_, mut outputs) = io.audio();
        let mut o = outputs.get_mut(self.out);
        for x in o.plane_mut(0) {
            self.n += 1;
            *x = self.scale * self.n as f64;
        }
    }
}

/// Source: writes `output_frame() + i` into every sample.
pub(crate) struct FrameStamp;
struct FrameStampP(AudioOutput);
impl Node<f64> for FrameStamp {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [out] = d.audio_outputs().indices().map_err(decl_err)?;
        Ok((d, Box::new(FrameStampP(out))))
    }
}
impl Processor<f64> for FrameStampP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let f = io.output_frame().get() as f64;
        let (_, mut outputs) = io.audio();
        let mut o = outputs.get_mut(self.0);
        for (i, x) in o.plane_mut(0).iter_mut().enumerate() {
            *x = f + i as f64;
        }
    }
}

/// `y = g * x`, no latency.
pub(crate) struct Gain(pub(crate) f64);
struct GainP {
    g: f64,
    i: AudioInput,
    o: AudioOutput,
}
impl Node<f64> for Gain {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_input(ChannelMap::MONO)
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [i] = d.audio_inputs().indices().map_err(decl_err)?;
        let [o] = d.audio_outputs().indices().map_err(decl_err)?;
        Ok((d, Box::new(GainP { g: self.0, i, o })))
    }
}
impl Processor<f64> for GainP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut block = io.audio_block(self.i, self.o);
        let (input, mut out) = block.split();
        for (y, x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            *y = self.g * *x;
        }
    }
}

/// Delays by exactly `l` frames and states latency `l`.
pub(crate) struct LatencyDelay(pub(crate) usize);
struct LatencyP {
    ring: Vec<f64>,
    pos: usize,
    i: AudioInput,
    o: AudioOutput,
}
impl Node<f64> for LatencyDelay {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::new(Samples::new(self.0)).unwrap())
            .audio_input(ChannelMap::MONO)
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [i] = d.audio_inputs().indices().map_err(decl_err)?;
        let [o] = d.audio_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(LatencyP {
                ring: vec![0.0; self.0],
                pos: 0,
                i,
                o,
            }),
        ))
    }
}
impl Processor<f64> for LatencyP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut block = io.audio_block(self.i, self.o);
        let (input, mut out) = block.split();
        let len = self.ring.len();
        for (y, x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            *y = self.ring[self.pos];
            self.ring[self.pos] = *x;
            self.pos = (self.pos + 1) % len;
        }
    }
}

/// A node that panics on its `n`th call (0-based) and passes its input before that.
pub(crate) struct PanicAt(pub(crate) u32);
struct PanicP {
    at: u32,
    calls: u32,
    i: AudioInput,
    o: AudioOutput,
}
impl Node<f64> for PanicAt {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_input(ChannelMap::MONO)
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [i] = d.audio_inputs().indices().map_err(decl_err)?;
        let [o] = d.audio_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(PanicP {
                at: self.0,
                calls: 0,
                i,
                o,
            }),
        ))
    }
}
impl Processor<f64> for PanicP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut block = io.audio_block(self.i, self.o);
        let (input, mut out) = block.split();
        for (y, x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            *y = *x;
        }
        self.calls += 1;
        if self.calls > self.at {
            panic!("test node panics");
        }
    }
}

pub(crate) fn tagged(tag: u32) -> Ump {
    Ump::from_words(&[0x2090_0000 | (tag & 0xffff)]).unwrap()
}

/// Emits one event at `offset` in every block that has the frame.
pub(crate) struct EventSource(pub(crate) usize);
struct EventSourceP {
    offset: usize,
    block: u32,
    o: EventOutput,
}
impl Node<f64> for EventSource {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .event_output(FixedRate::new(8).unwrap())
            .build()?;
        let [o] = d.event_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(EventSourceP {
                offset: self.0,
                block: 0,
                o,
            }),
        ))
    }
}
impl Processor<f64> for EventSourceP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let frames = io.block_frames().get();
        self.block += 1;
        if self.offset < frames {
            let _ = io.event_output(self.o).push(Timed {
                offset: Samples::new(self.offset),
                value: tagged(self.block),
            });
        }
    }
}

/// Passes events through, `l` frames later; states latency `l`. Its output's rate is its input's.
pub(crate) struct EventLatency(pub(crate) usize);
struct EventLatencyP {
    l: usize,
    pending: Vec<Timed<Ump>>,
    i: EventInput,
    o: EventOutput,
}
impl Node<f64> for EventLatency {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let chain = Declaration::new(Latency::new(Samples::new(self.0)).unwrap()).event_input();
        let [i] = chain
            .clone()
            .build()?
            .event_inputs()
            .indices()
            .map_err(decl_err)?;
        // It passes every event on, so its rate is its input's.
        let d = chain
            .event_output(RelativeRate::new(FixedRate::ZERO).plus(i, 1))
            .build()?;
        let [o] = d.event_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(EventLatencyP {
                l: self.0,
                pending: Vec::with_capacity(64),
                i,
                o,
            }),
        ))
    }
}
impl Processor<f64> for EventLatencyP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let n = io.block_frames().get();
        let arriving: Vec<Timed<Ump>> = Vec::new();
        let _ = arriving;
        for e in io.event_input(self.i).iter() {
            self.pending.push(Timed {
                offset: Samples::new(e.offset.get() + self.l),
                value: *e.value,
            });
        }
        let mut out = io.event_output(self.o);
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
struct EventToAudioP {
    i: EventInput,
    o: AudioOutput,
}
impl Node<f64> for EventToAudio {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .event_input()
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [i] = d.event_inputs().indices().map_err(decl_err)?;
        let [o] = d.audio_outputs().indices().map_err(decl_err)?;
        Ok((d, Box::new(EventToAudioP { i, o })))
    }
}
impl Processor<f64> for EventToAudioP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        {
            let (_, mut outputs) = io.audio();
            outputs.get_mut(self.o).plane_mut(0).fill(0.0);
        }
        let offsets: [usize; 16] = {
            let mut a = [usize::MAX; 16];
            for (k, e) in io.event_input(self.i).iter().take(16).enumerate() {
                a[k] = e.offset.get();
            }
            a
        };
        let (_, mut outputs) = io.audio();
        let mut o = outputs.get_mut(self.o);
        for off in offsets {
            if off != usize::MAX {
                o.plane_mut(0)[off] += 1.0;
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
struct MeetingP(Threads, AudioOutput);
impl Node<f64> for Meeting {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [o] = d.audio_outputs().indices().map_err(decl_err)?;
        Ok((d, Box::new(MeetingP(self.0.clone(), o))))
    }
}
impl Processor<f64> for MeetingP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.0.lock().unwrap().insert(std::thread::current().id());
        for _ in 0..MEETING_TURNS {
            if self.0.lock().unwrap().len() >= 2 {
                break;
            }
            std::thread::yield_now();
        }
        let (_, mut o) = io.audio();
        o.get_mut(self.1).plane_mut(0).fill(1.0);
    }
}

/// A sloppy source: it writes `1.0` into the first half of the block and leaves the rest as it found it. The rule is that a
/// node writes every frame of every output.
pub(crate) struct Sloppy;
struct SloppyP {
    out: AudioOutput,
}
impl Node<f64> for Sloppy {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [out] = d.audio_outputs().indices().map_err(decl_err)?;
        Ok((d, Box::new(SloppyP { out })))
    }
}
impl Processor<f64> for SloppyP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let (_, mut outputs) = io.audio();
        let mut out = outputs.get_mut(self.out);
        let plane = out.plane_mut(0);
        let half = plane.len() / 2;
        plane[..half].fill(1.0);
    }
}

// ---------------------------------------------------------------- silence and rest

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
/// of the calls so far), and a marked-silent, unwritten output in the others. It never reports rest.
pub(crate) struct Gated {
    pub(crate) scale: f64,
    pub(crate) pattern: u64,
    pub(crate) calls: Calls,
}
struct GatedP {
    scale: f64,
    pattern: u64,
    block: u64,
    calls: Calls,
    out: AudioOutput,
}
impl Node<f64> for Gated {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [out] = d.audio_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(GatedP {
                scale: self.scale,
                pattern: self.pattern,
                block: 0,
                calls: self.calls.clone(),
                out,
            }),
        ))
    }
}
impl Processor<f64> for GatedP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.calls.bump();
        let on = (self.pattern >> (self.block % 64)) & 1 == 1;
        self.block += 1;
        if !on {
            io.mark_audio_output_silent(self.out);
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
struct NegativeZeroP(AudioOutput);
impl Node<f64> for NegativeZero {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [out] = d.audio_outputs().indices().map_err(decl_err)?;
        Ok((d, Box::new(NegativeZeroP(out))))
    }
}
impl Processor<f64> for NegativeZeroP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let (_, mut outputs) = io.audio();
        outputs.get_mut(self.0).plane_mut(0).fill(-0.0);
    }
}

/// Source that marks its output silent in every block and writes nothing.
pub(crate) struct AlwaysSilent(pub(crate) Calls);
struct AlwaysSilentP(AudioOutput, Calls);
impl Node<f64> for AlwaysSilent {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [out] = d.audio_outputs().indices().map_err(decl_err)?;
        Ok((d, Box::new(AlwaysSilentP(out, self.0.clone()))))
    }
}
impl Processor<f64> for AlwaysSilentP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.1.bump();
        io.mark_audio_output_silent(self.0);
    }
}

/// A source with no input that writes `scale * (output_frame + i + 1)` and never marks or rests, and counts its calls.
pub(crate) struct CountedSource {
    pub(crate) scale: f64,
    pub(crate) calls: Calls,
}
struct CountedSourceP(f64, Calls, AudioOutput);
impl Node<f64> for CountedSource {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [out] = d.audio_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(CountedSourceP(self.scale, self.calls.clone(), out)),
        ))
    }
}
impl Processor<f64> for CountedSourceP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.1.bump();
        let f = io.output_frame().get() as f64;
        let (_, mut outputs) = io.audio();
        for (i, x) in outputs.get_mut(self.2).plane_mut(0).iter_mut().enumerate() {
            *x = self.0 * (f + i as f64 + 1.0);
        }
    }
}

/// `y = g * x`, silent in and silent out: with a silent input it marks its output silent, writes nothing and reports rest.
/// `work` extra multiply-adds a sample stand for a heavy effect.
pub(crate) struct RestGain {
    pub(crate) g: f64,
    pub(crate) work: usize,
    pub(crate) calls: Calls,
    /// Whether a silent input is answered at once (marked output, no work). A node that is not told, or ignores what it is
    /// told, does its work on the zeros it reads and only reports rest.
    pub(crate) early_out: bool,
    /// Whether the node tells the graph it rests. A node that never does is called in every block, and renders the same bits.
    pub(crate) reports_rest: bool,
}
struct RestGainP {
    g: f64,
    work: usize,
    early_out: bool,
    reports_rest: bool,
    calls: Calls,
    i: AudioInput,
    o: AudioOutput,
}
impl Node<f64> for RestGain {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_input(ChannelMap::MONO)
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [i] = d.audio_inputs().indices().map_err(decl_err)?;
        let [o] = d.audio_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(RestGainP {
                g: self.g,
                work: self.work,
                early_out: self.early_out,
                reports_rest: self.reports_rest,
                calls: self.calls.clone(),
                i,
                o,
            }),
        ))
    }
}
impl Processor<f64> for RestGainP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.calls.bump();
        let silent = io.audio_input_is_silent(self.i);
        if silent && self.early_out {
            io.mark_audio_output_silent(self.o);
            if self.reports_rest {
                io.report_rest();
            }
            return;
        }
        let mut block = io.audio_block(self.i, self.o);
        let (input, mut out) = block.split();
        for (y, x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            let mut acc = *x;
            for _ in 0..self.work {
                acc = std::hint::black_box(acc * 0.999_999 + 1e-9);
            }
            // `work` only costs time: the result is `g * x` exactly
            let _ = acc;
            *y = self.g * *x;
        }
        if silent && self.reports_rest {
            io.report_rest();
        }
    }
}

/// A one-pole filter `z = b x + a z`, `y = z`, that reports rest only once `z` is exactly `+0.0` and its input is silent.
pub(crate) struct RestPole {
    pub(crate) a: f64,
    pub(crate) b: f64,
    pub(crate) calls: Calls,
    /// Whether the node tells the graph it rests.
    pub(crate) reports_rest: bool,
}
struct RestPoleP {
    a: f64,
    b: f64,
    z: f64,
    reports_rest: bool,
    calls: Calls,
    i: AudioInput,
    o: AudioOutput,
}
impl Node<f64> for RestPole {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_input(ChannelMap::MONO)
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [i] = d.audio_inputs().indices().map_err(decl_err)?;
        let [o] = d.audio_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(RestPoleP {
                a: self.a,
                b: self.b,
                z: 0.0,
                reports_rest: self.reports_rest,
                calls: self.calls.clone(),
                i,
                o,
            }),
        ))
    }
}
impl Processor<f64> for RestPoleP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.calls.bump();
        let silent = io.audio_input_is_silent(self.i);
        if silent && self.z.to_bits() == 0 {
            io.mark_audio_output_silent(self.o);
            if self.reports_rest {
                io.report_rest();
            }
            return;
        }
        let mut block = io.audio_block(self.i, self.o);
        let (input, mut out) = block.split();
        for (y, x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            self.z = self.b * *x + self.a * self.z;
            *y = self.z;
        }
        if silent && self.z.to_bits() == 0 && self.reports_rest {
            io.report_rest();
        }
    }
}

/// A fixed delay of `len` frames with no declared latency (a delay effect): `y[t] = x[t - len]`, zero before. It rests once
/// its last `len` input frames were all zero, because its ring then holds only zeros.
pub(crate) struct RestDelayFx {
    pub(crate) len: usize,
    pub(crate) calls: Calls,
    /// Whether the node tells the graph it rests.
    pub(crate) reports_rest: bool,
}
struct RestDelayFxP {
    reports_rest: bool,
    ring: Vec<f64>,
    pos: usize,
    /// How many of the latest input frames, up to `len`, were zero in a row.
    zeros: usize,
    calls: Calls,
    i: AudioInput,
    o: AudioOutput,
}
impl Node<f64> for RestDelayFx {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_input(ChannelMap::MONO)
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [i] = d.audio_inputs().indices().map_err(decl_err)?;
        let [o] = d.audio_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(RestDelayFxP {
                reports_rest: self.reports_rest,
                ring: vec![0.0; self.len],
                pos: 0,
                zeros: self.len,
                calls: self.calls.clone(),
                i,
                o,
            }),
        ))
    }
}
impl Processor<f64> for RestDelayFxP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.calls.bump();
        let len = self.ring.len();
        let silent = io.audio_input_is_silent(self.i);
        if silent && self.zeros >= len {
            io.mark_audio_output_silent(self.o);
            if self.reports_rest {
                io.report_rest();
            }
            return;
        }
        let mut block = io.audio_block(self.i, self.o);
        let (input, mut out) = block.split();
        for (y, x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            *y = self.ring[self.pos];
            self.ring[self.pos] = *x;
            self.pos = (self.pos + 1) % len;
            self.zeros = if x.to_bits() == 0 {
                (self.zeros + 1).min(len)
            } else {
                0
            };
        }
        if self.zeros >= len && self.reports_rest {
            io.report_rest();
        }
    }
}

/// A synth: an event at offset `k` of a block starts a ramp `1, 2, .., 64` at the output frame `u` of the event, over the
/// frames `u .. u + 64`; a second event restarts it. With no ramp it marks its output silent and rests. It keeps time by
/// `output_frame`, so a skipped block costs it nothing.
pub(crate) struct RestSynth {
    pub(crate) calls: Calls,
    /// Whether the node tells the graph it rests.
    pub(crate) reports_rest: bool,
}
struct RestSynthP {
    calls: Calls,
    reports_rest: bool,
    start: Option<u64>,
    i: EventInput,
    o: AudioOutput,
}
pub(crate) const RAMP: u64 = 64;
impl Node<f64> for RestSynth {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .event_input()
            .audio_output(ChannelMap::MONO)
            .build()?;
        let [i] = d.event_inputs().indices().map_err(decl_err)?;
        let [o] = d.audio_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(RestSynthP {
                calls: self.calls.clone(),
                reports_rest: self.reports_rest,
                start: None,
                i,
                o,
            }),
        ))
    }
}
impl Processor<f64> for RestSynthP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.calls.bump();
        let f = io.output_frame().get();
        let n = io.block_frames().get() as u64;
        let mut offsets = [usize::MAX; 16];
        for (k, e) in io.event_input(self.i).iter().take(16).enumerate() {
            offsets[k] = e.offset.get();
        }
        let active = self.start.is_some_and(|s| s + RAMP > f);
        if !active && offsets[0] == usize::MAX {
            self.start = None;
            io.mark_audio_output_silent(self.o);
            if self.reports_rest {
                io.report_rest();
            }
            return;
        }
        let mut next = 0;
        let (_, mut outputs) = io.audio();
        for (i, y) in outputs.get_mut(self.o).plane_mut(0).iter_mut().enumerate() {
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
            if self.reports_rest {
                io.report_rest();
            }
        }
    }
}

/// Emits one event at `offset` in the blocks whose bit of `pattern` is set, none in the others. It never rests.
pub(crate) struct EventAt {
    pub(crate) pattern: u64,
    pub(crate) offset: usize,
    pub(crate) calls: Calls,
}
struct EventAtP {
    pattern: u64,
    offset: usize,
    block: u64,
    calls: Calls,
    o: EventOutput,
}
impl Node<f64> for EventAt {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .event_output(FixedRate::new(8).unwrap())
            .build()?;
        let [o] = d.event_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(EventAtP {
                pattern: self.pattern,
                offset: self.offset,
                block: 0,
                calls: self.calls.clone(),
                o,
            }),
        ))
    }
}
impl Processor<f64> for EventAtP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.calls.bump();
        let on = (self.pattern >> (self.block % 64)) & 1 == 1;
        self.block += 1;
        if on && self.offset < io.block_frames().get() {
            let _ = io.event_output(self.o).push(Timed {
                offset: Samples::new(self.offset),
                value: tagged(self.block as u32),
            });
        }
    }
}

// ---------------------------------------------------------------- in-place nodes

/// `x := g * x` in place, over an in-place audio port.
pub(crate) struct MutGain(pub(crate) f64);
struct MutGainP {
    g: f64,
    port: tutti_graph::AudioMut,
}
impl Node<f64> for MutGain {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_mut(ChannelMap::MONO)
            .build()?;
        let [port] = d.audio_muts().indices().map_err(decl_err)?;
        Ok((d, Box::new(MutGainP { g: self.0, port })))
    }
}
impl Processor<f64> for MutGainP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut buffer = io.audio_mut(self.port);
        for x in buffer.plane_mut(0) {
            *x *= self.g;
        }
    }
}

/// `x := g * x` in place that, with a silent input, does no work and reports rest.
pub(crate) struct RestMutGain {
    pub(crate) g: f64,
    pub(crate) calls: Calls,
}
struct RestMutGainP {
    g: f64,
    calls: Calls,
    port: tutti_graph::AudioMut,
}
impl Node<f64> for RestMutGain {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_mut(ChannelMap::MONO)
            .build()?;
        let [port] = d.audio_muts().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(RestMutGainP {
                g: self.g,
                calls: self.calls.clone(),
                port,
            }),
        ))
    }
}
impl Processor<f64> for RestMutGainP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.calls.bump();
        if io.audio_mut_is_silent(self.port) {
            io.report_rest();
            return;
        }
        let mut buffer = io.audio_mut(self.port);
        for x in buffer.plane_mut(0) {
            *x *= self.g;
        }
    }
}

/// Adds `semitones` to the note of every event that passes, in place, at the same offsets.
pub(crate) struct Transpose(pub(crate) i32);
struct TransposeP {
    semitones: i32,
    port: tutti_graph::EventMut,
}
impl Node<f64> for Transpose {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .event_mut(FixedRate::new(0).unwrap())
            .build()?;
        let [port] = d.event_muts().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(TransposeP {
                semitones: self.0,
                port,
            }),
        ))
    }
}
impl Processor<f64> for TransposeP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let shift = i64::from(self.semitones) << 8;
        io.event_mut(self.port).values_mut().for_each(|value| {
            let word = value.words()[0];
            *value = Ump::from_words(&[(i64::from(word) + shift) as u32]).unwrap();
        });
    }
}

/// Keeps the events whose note is at least `min`, in place.
pub(crate) struct KeepFrom(pub(crate) u32);
struct KeepFromP {
    min: u32,
    port: tutti_graph::EventMut,
}
impl Node<f64> for KeepFrom {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .event_mut(FixedRate::new(0).unwrap())
            .build()?;
        let [port] = d.event_muts().indices().map_err(decl_err)?;
        Ok((d, Box::new(KeepFromP { min: self.0, port })))
    }
}
impl Processor<f64> for KeepFromP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let min = self.min;
        io.event_mut(self.port)
            .retain(|event| (event.value.words()[0] >> 8) & 0xff >= min);
    }
}

/// The word of a note-on of `note` with velocity `velocity`.
pub(crate) fn note(note: u32, velocity: u32) -> u32 {
    0x2090_0000 | (note << 8) | velocity
}

/// Emits the events of its list whose offset is inside the block, in every block. Capacity 8.
pub(crate) struct EventList(pub(crate) Vec<(usize, u32)>);
struct EventListP {
    list: Vec<(usize, u32)>,
    o: EventOutput,
}
impl Node<f64> for EventList {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .event_output(FixedRate::new(8).unwrap())
            .build()?;
        let [o] = d.event_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(EventListP {
                list: self.0.clone(),
                o,
            }),
        ))
    }
}
impl Processor<f64> for EventListP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let frames = io.block_frames().get();
        let mut out = io.event_output(self.o);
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
struct BurstP {
    count: usize,
    o: EventOutput,
}
impl Node<f64> for Burst {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .event_output(FixedRate::new(self.0 as u32).unwrap())
            .build()?;
        let [o] = d.event_outputs().indices().map_err(decl_err)?;
        Ok((d, Box::new(BurstP { count: self.0, o })))
    }
}
impl Processor<f64> for BurstP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let frames = io.block_frames().get();
        let mut out = io.event_output(self.o);
        for i in 0..self.count {
            let _ = out.push(Timed {
                offset: Samples::new(i * frames / self.count),
                value: Ump::from_words(&[note(30 + (i % 90) as u32, 1 + (i / 90) as u32 % 100)])
                    .unwrap(),
            });
        }
    }
}

/// An ordinary node, not an in-place port: for each event in, `copies` events out at its offset, the `i`th a note `i` velocity
/// steps above the one in. Its output's rate is `copies` times its input's: the relative rate `a = copies`, `b = 0`.
pub(crate) struct Chord(pub(crate) u32);
struct ChordP {
    copies: u32,
    /// The events of the block, made with room for 4096 so the audio thread allocates nothing.
    scratch: Vec<Timed<Ump>>,
    i: EventInput,
    o: EventOutput,
}
impl Node<f64> for Chord {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let chain = Declaration::new(Latency::ZERO).event_input();
        let [i] = chain
            .clone()
            .build()?
            .event_inputs()
            .indices()
            .map_err(decl_err)?;
        let d = chain
            .event_output(RelativeRate::new(FixedRate::ZERO).plus(i, self.0))
            .build()?;
        let [o] = d.event_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(ChordP {
                copies: self.0,
                scratch: Vec::with_capacity(4096),
                i,
                o,
            }),
        ))
    }
}
impl Processor<f64> for ChordP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        // The input's events are copied out first, so the input and output views are not alive together.
        self.scratch.clear();
        for event in io.event_input(self.i).iter() {
            if self.scratch.len() < self.scratch.capacity() {
                self.scratch.push(Timed {
                    offset: event.offset,
                    value: *event.value,
                });
            }
        }
        let mut out = io.event_output(self.o);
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
struct MergeP {
    scratch: Vec<Timed<Ump>>,
    inputs: [EventInput; 2],
    o: EventOutput,
}
impl Node<f64> for Merge {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let chain = Declaration::new(Latency::ZERO).event_input().event_input();
        let inputs: [EventInput; 2] = chain
            .clone()
            .build()?
            .event_inputs()
            .indices()
            .map_err(decl_err)?;
        let [first, second] = inputs;
        let d = chain
            .event_output(
                RelativeRate::new(FixedRate::ZERO)
                    .plus(first, 1)
                    .plus(second, 1),
            )
            .build()?;
        let [o] = d.event_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(MergeP {
                scratch: Vec::with_capacity(4096),
                inputs,
                o,
            }),
        ))
    }
}
impl Processor<f64> for MergeP {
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
        let mut out = io.event_output(self.o);
        for event in &self.scratch {
            let _ = out.push(*event);
        }
    }
}

/// An in-place event port that adds up to `added` events in any window and edits nothing: only its declared rate matters.
pub(crate) struct Adder(pub(crate) u32);
struct AdderP;
impl Node<f64> for Adder {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .event_mut(FixedRate::new(self.0).unwrap())
            .build()?;
        Ok((d, Box::new(AdderP)))
    }
}
impl Processor<f64> for AdderP {
    fn process(&mut self, _: &mut Io<'_, '_, f64>) {}
}

/// A node that breaks its declared rate: its output is relative (`a = 1`, `b = 0`) and it pushes two events for each event in.
pub(crate) struct Greedy;
struct GreedyP {
    scratch: Vec<Timed<Ump>>,
    i: EventInput,
    o: EventOutput,
}
impl Node<f64> for Greedy {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let chain = Declaration::new(Latency::ZERO).event_input();
        let [i] = chain
            .clone()
            .build()?
            .event_inputs()
            .indices()
            .map_err(decl_err)?;
        let d = chain
            .event_output(RelativeRate::new(FixedRate::ZERO).plus(i, 1))
            .build()?;
        let [o] = d.event_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(GreedyP {
                scratch: Vec::with_capacity(4096),
                i,
                o,
            }),
        ))
    }
}
impl Processor<f64> for GreedyP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        self.scratch.clear();
        for event in io.event_input(self.i).iter() {
            if self.scratch.len() < self.scratch.capacity() {
                self.scratch.push(Timed {
                    offset: event.offset,
                    value: *event.value,
                });
            }
        }
        let mut out = io.event_output(self.o);
        for event in &self.scratch {
            // Twice each: the second of a pair is past the rate when the block is full.
            let _ = out.push(*event);
            let _ = out.push(*event);
        }
    }
}

/// An in-place event port that adds one event in any window and pushes three extra events at the end of each block.
pub(crate) struct Overadd;
struct OveraddP(tutti_graph::EventMut);
impl Node<f64> for Overadd {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .event_mut(FixedRate::new(1).unwrap())
            .build()?;
        let [port] = d.event_muts().indices().map_err(decl_err)?;
        Ok((d, Box::new(OveraddP(port))))
    }
}
impl Processor<f64> for OveraddP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let last = Samples::new(io.block_frames().get() - 1);
        let mut port = io.event_mut(self.0);
        for step in 0..3 {
            let _ = port.push(Timed {
                offset: last,
                value: tagged(0x7000 + step),
            });
        }
    }
}

/// What a recorder saw: the frame (the block's output frame and the offset) and the first word of each event.
pub(crate) type Log = std::sync::Arc<std::sync::Mutex<Vec<(u64, u32)>>>;

/// A new log with room for many events, so that recording allocates nothing.
pub(crate) fn log() -> Log {
    std::sync::Arc::new(std::sync::Mutex::new(Vec::with_capacity(1 << 16)))
}

/// Records every event at its event input.
pub(crate) struct Recorder(pub(crate) Log);
struct RecorderP {
    log: Log,
    i: EventInput,
}
impl Node<f64> for Recorder {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO).event_input().build()?;
        let [i] = d.event_inputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(RecorderP {
                log: self.0.clone(),
                i,
            }),
        ))
    }
}
impl Processor<f64> for RecorderP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let base = io.output_frame().get();
        let mut log = self.log.lock().unwrap();
        for e in io.event_input(self.i).iter() {
            if log.len() < log.capacity() {
                log.push((base + e.offset.get() as u64, e.value.words()[0]));
            }
        }
    }
}

/// Records every event at its event input with the frame rendered when it came: the node counts
/// the frames of its blocks from `first`, the frame of its first block.
pub(crate) struct RenderedRecorder(pub(crate) Log, pub(crate) u64);
struct RenderedRecorderP {
    log: Log,
    frame: u64,
    i: EventInput,
}
impl Node<f64> for RenderedRecorder {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO).event_input().build()?;
        let [i] = d.event_inputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(RenderedRecorderP {
                log: self.0.clone(),
                frame: self.1,
                i,
            }),
        ))
    }
}
impl Processor<f64> for RenderedRecorderP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut log = self.log.lock().unwrap();
        for e in io.event_input(self.i).iter() {
            if log.len() < log.capacity() {
                log.push((self.frame + e.offset.get() as u64, e.value.words()[0]));
            }
        }
        self.frame += io.block_frames().get() as u64;
    }
}

/// An in-place event port that adds none and edits nothing.
pub(crate) struct Narrow;
struct NarrowP;
impl Node<f64> for Narrow {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .event_mut(FixedRate::new(0).unwrap())
            .build()?;
        Ok((d, Box::new(NarrowP)))
    }
}
impl Processor<f64> for NarrowP {
    fn process(&mut self, _: &mut Io<'_, '_, f64>) {}
}

/// A stereo source: channel 0 is the frame number, channel 1 its negative.
pub(crate) struct Pair;
struct PairP(AudioOutput);
impl Node<f64> for Pair {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .audio_output(ChannelMap::STEREO)
            .build()?;
        let [out] = d.audio_outputs().indices().map_err(decl_err)?;
        Ok((d, Box::new(PairP(out))))
    }
}
impl Processor<f64> for PairP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let f = io.output_frame().get() as f64;
        let (_, mut outputs) = io.audio();
        let mut o = outputs.get_mut(self.0);
        for (i, x) in o.plane_mut(0).iter_mut().enumerate() {
            *x = f + i as f64;
        }
        for (i, x) in o.plane_mut(1).iter_mut().enumerate() {
            *x = -(f + i as f64);
        }
    }
}

/// An event on every frame that is a multiple of 20, tagged by the frame number, so the events do not depend on how the
/// frames are cut into blocks.
pub(crate) struct EveryTwentieth;
struct EveryTwentiethP(EventOutput);
impl Node<f64> for EveryTwentieth {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .event_output(FixedRate::new(8).unwrap())
            .build()?;
        let [o] = d.event_outputs().indices().map_err(decl_err)?;
        Ok((d, Box::new(EveryTwentiethP(o))))
    }
}
impl Processor<f64> for EveryTwentiethP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let f = io.output_frame().get();
        let frames = io.block_frames().get();
        let mut out = io.event_output(self.0);
        for i in 0..frames {
            if (f + i as u64).is_multiple_of(20) {
                let _ = out.push(Timed {
                    offset: Samples::new(i),
                    value: tagged(((f + i as u64) % 1000) as u32),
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
    pub(crate) fn at(self, t: u64, kappa: usize, mu: usize) -> usize {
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
struct RateSourceP {
    kappa: usize,
    mu: usize,
    pattern: Pattern,
    frame: u64,
    out: EventOutput,
}
impl Node<f64> for RateSource {
    fn prepare(
        &mut self,
        config: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .event_output(FixedRate::new(self.kappa as u32).unwrap())
            .build()?;
        let [out] = d.event_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(RateSourceP {
                kappa: self.kappa,
                mu: config.max_block().get(),
                pattern: self.pattern,
                frame: 0,
                out,
            }),
        ))
    }
}
impl Processor<f64> for RateSourceP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let n = io.block_frames().get();
        let mut out = io.event_output(self.out);
        for offset in 0..n {
            let t = self.frame + offset as u64;
            for _ in 0..self.pattern.at(t, self.kappa, self.mu) {
                let _ = out.push(Timed {
                    offset: Samples::new(offset),
                    value: tagged(t as u32),
                });
            }
        }
        self.frame += n as u64;
    }
}

/// A source that pushes `kappa` events at the start of each block: of its first `bursts` blocks, or of every block when
/// `bursts` is `None`.
pub(crate) struct Bursts {
    pub(crate) kappa: usize,
    pub(crate) bursts: Option<u32>,
}
struct BurstsP {
    kappa: usize,
    bursts: Option<u32>,
    block: u32,
    out: EventOutput,
}
impl Node<f64> for Bursts {
    fn prepare(
        &mut self,
        _: &RenderConfig,
    ) -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
        let d = Declaration::new(Latency::ZERO)
            .event_output(FixedRate::new(self.kappa as u32).unwrap())
            .build()?;
        let [out] = d.event_outputs().indices().map_err(decl_err)?;
        Ok((
            d,
            Box::new(BurstsP {
                kappa: self.kappa,
                bursts: self.bursts,
                block: 0,
                out,
            }),
        ))
    }
}
impl Processor<f64> for BurstsP {
    fn process(&mut self, io: &mut Io<'_, '_, f64>) {
        let mut out = io.event_output(self.out);
        if self.bursts.is_none_or(|bursts| self.block < bursts) {
            for i in 0..self.kappa {
                let _ = out.push(Timed {
                    offset: Samples::ZERO,
                    value: tagged(self.block * 100 + i as u32),
                });
            }
        }
        self.block += 1;
    }
}
