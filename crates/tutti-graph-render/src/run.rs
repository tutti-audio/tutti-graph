//! The audio path of an instance: its operations, resolved by `Instance::new`, and what each does in a
//! block.
//!
//! An operation indexes nothing and looks nothing up: every range and cell it touches is in its
//! record. What can fail is a borrow of memory or of a node's state that the plan proves never
//! conflicts; the memory and the cell name the breach and panic rather than go on.

use crate::instance::Instance;
use crate::line::{AudioRing, EventList};
use crate::node::NodeHandle;
use crate::value::{AudioIn, AudioValue, EventIn, EventValue};
use arrayvec::ArrayVec;
use std::sync::Arc;
use tutti_buffers::{ChannelCount, Float, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_graph_memory::{Ref, RefMut};
use tutti_graph_node::{Arrival, EventPortState, Io, MAX_PORTS_PER_KIND, OutputFrame, PortViews};
use tutti_graph_pool::{ExclusiveCell, TaskId};
use tutti_graph_spec::{NodeKey, Sent};
use tutti_rt_log::{Level, Record, Sender};
use tutti_rt_metrics::SharedCounter;
use tutti_rt_panic::Fused;
use tutti_rt_seqlock::Generation;
use tutti_ump::Ump;
use tutti_units::{Frame, Samples, Seconds};

/// One operation of a task, with everything it touches resolved.
pub(crate) enum Op<F: Float> {
    Process(Call<F>),
    SumAudio {
        inputs: Box<[AudioValue]>,
        output: AudioValue,
    },
    SumEvents {
        inputs: Box<[EventValue]>,
        output: EventValue,
    },
    DuplicateAudio {
        input: AudioIn,
        output: AudioValue,
    },
    DuplicateEvents {
        input: EventIn,
        output: EventValue,
    },
    /// The feed of an audio line from the value its feeder just wrote.
    FeedAudio {
        value: AudioValue,
        ring: Arc<AudioRing<F>>,
    },
    /// The feed of an event line of `length` frames from the value its feeder just wrote, which the
    /// plan `plan` sent.
    FeedEvents {
        value: EventValue,
        list: Arc<EventList>,
        length: usize,
        plan: Generation,
    },
    /// A tap of an audio line, `length` frames back.
    DelayAudio {
        ring: Arc<AudioRing<F>>,
        length: usize,
        output: AudioValue,
    },
    /// A tap of an event line, `length` frames back, of the events of the plans `sent`.
    DelayEvents {
        list: Arc<EventList>,
        length: usize,
        sent: Sent,
        output: EventValue,
    },
}

/// The call of a node: its state, and the values of its ports in the order of its declaration.
pub(crate) struct Call<F: Float> {
    pub(crate) key: NodeKey,
    pub(crate) node: NodeHandle<F>,
    pub(crate) arrival: Arrival,
    pub(crate) audio_inputs: Box<[AudioIn]>,
    pub(crate) audio_outputs: Box<[AudioValue]>,
    pub(crate) audio_in_place: Box<[InPlace<AudioValue>]>,
    pub(crate) event_inputs: Box<[EventIn]>,
    pub(crate) event_outputs: Box<[EventValue]>,
    pub(crate) event_in_place: Box<[InPlace<EventValue>]>,
    /// What the call keeps across blocks of this instance: one participant runs it at a time.
    pub(crate) state: ExclusiveCell<CallState>,
}

/// An in-place port's value on entry and after the call: one range of memory.
pub(crate) struct InPlace<V> {
    pub(crate) input: V,
    pub(crate) output: V,
}

/// The event ports of a call across blocks: each port's count and rate, the event outputs first and
/// then the in-place ports, and the refusals of those rates already added to the node's metrics.
pub(crate) struct CallState {
    pub(crate) ports: Box<[EventPortState]>,
    pub(crate) counted: u64,
}

/// What one participant keeps across the tasks it runs: the channel its nodes' records go into, and
/// the block it last set the thread's log level for.
#[derive(Debug)]
pub(crate) struct Participant {
    pub(crate) sender: Sender,
    pub(crate) block: u64,
}

/// What every task of a block shares.
#[derive(Clone, Copy)]
pub(crate) struct Block<'a> {
    pub(crate) start: Frame,
    pub(crate) frames: Samples,
    pub(crate) skipped: &'a SharedCounter<u64>,
    pub(crate) lost_line_events: &'a SharedCounter<u64>,
}

/// An audio input borrowed to read: a range of memory, or the silence buffer, at a width.
enum AudioBorrow<'a, F: Float + 'a> {
    Memory(Ref<'a, F>, ChannelCount),
    Silence(ChannelCount),
}

/// Whole planes of the largest block over `samples`: a value's range is its width times that.
fn planes<F: Float>(samples: &[F], channels: ChannelCount) -> Planes<'_, F> {
    Planes::new(samples, channels).unwrap_or_else(|_| Planes::mono(&[]))
}

/// Writable whole planes over `samples`; see [`planes`].
fn planes_mut<F: Float>(samples: &mut [F], channels: ChannelCount) -> PlanesMut<'_, F> {
    match PlanesMut::new(samples, channels) {
        Ok(planes) => planes,
        Err(_) => PlanesMut::mono(&mut []),
    }
}

impl<F: Float> Instance<F> {
    /// Borrows `value` to read: the silence buffer when it is silent, so the memory of a silent
    /// value, unwritten this block, is never read.
    fn borrow_value(&self, value: &AudioValue) -> AudioBorrow<'_, F> {
        if value.is_silent() {
            AudioBorrow::Silence(value.channels)
        } else {
            AudioBorrow::Memory(self.audio.borrow(value.range.clone()), value.channels)
        }
    }

    fn borrow_audio(&self, read: &AudioIn) -> AudioBorrow<'_, F> {
        match read {
            AudioIn::Value(value) => self.borrow_value(value),
            AudioIn::Silence(channels) => AudioBorrow::Silence(*channels),
        }
    }

    /// The planes of a claimed input.
    fn input_planes<'a>(
        &'a self,
        input: &'a AudioBorrow<'a, F>,
        silence: &'a [F],
    ) -> Planes<'a, F> {
        match input {
            AudioBorrow::Memory(samples, channels) => planes(samples, *channels),
            AudioBorrow::Silence(channels) => {
                let len = (channels.count() * self.block).min(silence.len());
                planes(silence.get(..len).unwrap_or_default(), *channels)
            }
        }
    }

    /// The events `read` holds this block.
    fn borrow_events(&self, read: &EventIn) -> Option<Ref<'_, Timed<Ump>>> {
        match read {
            EventIn::Value(value) if value.len() > 0 => Some(self.events.borrow(value.filled())),
            _ => None,
        }
    }

    /// Runs task `task` of the block `block` on the participant `participant`.
    pub(crate) fn run_task(&self, participant: &mut Participant, task: TaskId, block: Block<'_>) {
        let Some(ops) = self.tasks.get(task.get() as usize) else {
            return;
        };
        for op in ops {
            match op {
                Op::Process(call) => self.call(call, participant, block),
                Op::SumAudio { inputs, output } => self.sum_audio(inputs, output, block.frames),
                Op::SumEvents { inputs, output } => self.sum_events(inputs, output),
                Op::DuplicateAudio { input, output } => {
                    self.duplicate_audio(input, output, block.frames);
                }
                Op::DuplicateEvents { input, output } => self.duplicate_events(input, output),
                Op::FeedAudio { value, ring } => self.feed_audio(value, ring, block),
                Op::FeedEvents {
                    value,
                    list,
                    length,
                    plan,
                } => self.feed_events(value, list, *length, *plan, block),
                Op::DelayAudio {
                    ring,
                    length,
                    output,
                } => self.delay_audio(ring, *length, output, block),
                Op::DelayEvents {
                    list,
                    length,
                    sent,
                    output,
                } => self.delay_events(list, *length, *sent, output, block),
            }
        }
    }

    /// Marks every output of `call` silent, without touching its memory.
    fn silence_outputs(call: &Call<F>) {
        for value in call
            .audio_outputs
            .iter()
            .chain(call.audio_in_place.iter().map(|port| &port.output))
        {
            value.set_silent(true);
        }
        for value in call
            .event_outputs
            .iter()
            .chain(call.event_in_place.iter().map(|port| &port.output))
        {
            value.set_len(0);
        }
    }

    /// Calls a node over its ports. A node at rest whose inputs are all silent is not called: its
    /// outputs are silent, and its processor and the memory of its outputs are untouched.
    fn call(&self, call: &Call<F>, participant: &mut Participant, block: Block<'_>) {
        let mut node = call.node.lock();
        let inputs_silent = call.audio_inputs.iter().all(AudioIn::is_silent)
            && call
                .audio_in_place
                .iter()
                .all(|port| port.input.is_silent())
            && call.event_inputs.iter().all(EventIn::is_silent)
            && call.event_in_place.iter().all(|port| port.input.len() == 0);
        if node.at_rest && inputs_silent {
            Self::silence_outputs(call);
            block.skipped.add(1);
            return;
        }
        let frames = block.frames;
        let silence = self.audio.borrow(self.silence.clone());
        let mut audio_in: ArrayVec<AudioBorrow<'_, F>, MAX_PORTS_PER_KIND> = ArrayVec::new();
        for read in &call.audio_inputs {
            audio_in.push(self.borrow_audio(read));
        }
        let mut audio_out: ArrayVec<RefMut<'_, F>, MAX_PORTS_PER_KIND> = ArrayVec::new();
        for value in &call.audio_outputs {
            let mut samples = self.audio.borrow_mut(value.range.clone());
            if cfg!(debug_assertions) {
                // A node writes every frame of every output: a frame it skips reads as NaN.
                samples.fill(F::from_f32(f32::NAN));
            }
            audio_out.push(samples);
        }
        // An in-place port holds its input in its memory: a silent input was never written, so the
        // memory is zeroed for the call.
        let mut audio_mut: ArrayVec<(RefMut<'_, F>, bool), MAX_PORTS_PER_KIND> = ArrayVec::new();
        for port in &call.audio_in_place {
            let silent = port.input.is_silent();
            let mut samples = self.audio.borrow_mut(port.output.range.clone());
            if silent {
                planes_mut(&mut samples, port.output.channels).silence();
            }
            audio_mut.push((samples, silent));
        }
        let mut event_in: ArrayVec<Option<Ref<'_, Timed<Ump>>>, MAX_PORTS_PER_KIND> =
            ArrayVec::new();
        for read in &call.event_inputs {
            event_in.push(self.borrow_events(read));
        }
        let mut event_out: ArrayVec<RefMut<'_, Timed<Ump>>, MAX_PORTS_PER_KIND> = ArrayVec::new();
        for value in &call.event_outputs {
            event_out.push(self.events.borrow_mut(value.slots.clone()));
        }
        let mut event_mut: ArrayVec<RefMut<'_, Timed<Ump>>, MAX_PORTS_PER_KIND> = ArrayVec::new();
        for port in &call.event_in_place {
            event_mut.push(self.events.borrow_mut(port.output.slots.clone()));
        }
        let mut state = call.state.lock();
        let ports = &mut state.ports;
        let outputs = call.event_outputs.len();
        for port in ports.iter_mut().take(outputs) {
            port.set_len(0);
        }
        for (port, in_place) in ports.iter_mut().skip(outputs).zip(&call.event_in_place) {
            port.set_len(in_place.input.len());
        }

        let node = &mut *node;
        let start = web_time::Instant::now();
        let (called, rest, marked) = {
            let mut views = PortViews::<F>::new();
            for input in &audio_in {
                let silent = matches!(input, AudioBorrow::Silence(_));
                let _ = views.push_audio_input(self.input_planes(input, &silence), silent);
            }
            for (samples, value) in audio_out.iter_mut().zip(&call.audio_outputs) {
                let _ = views.push_audio_output(planes_mut(samples, value.channels));
            }
            for ((samples, silent), port) in audio_mut.iter_mut().zip(&call.audio_in_place) {
                let _ = views.push_audio_mut(planes_mut(samples, port.output.channels), *silent);
            }
            for events in &event_in {
                let _ = views.push_event_input(events.as_deref().unwrap_or_default());
            }
            let (out_ports, mut_ports) = ports.split_at_mut(outputs);
            for (slots, port) in event_out.iter_mut().zip(out_ports) {
                let _ = views.push_event_output(slots, port);
            }
            for (slots, port) in event_mut.iter_mut().zip(mut_ports) {
                let _ = views.push_event_mut(slots, port);
            }
            let output = OutputFrame::new(block.start, self.alignment, call.arrival);
            let called = match Io::new(&mut views, frames, output) {
                Ok(mut io) => node.fuse.run(|| node.processor.process(&mut io)),
                Err(_) => Fused::Skipped,
            };
            let marked: ArrayVec<bool, MAX_PORTS_PER_KIND> =
                views.audio_outputs_marked_silent().collect();
            (called, views.rest_reported(), marked)
        };
        match called {
            Fused::Ran(()) => {
                let elapsed = start.elapsed().as_secs_f64();
                node.writers.last_call_time.set(Seconds::new(elapsed));
                node.at_rest = rest;
                for (value, marked) in call.audio_outputs.iter().zip(marked) {
                    value.set_silent(marked);
                }
                for port in &call.audio_in_place {
                    port.output.set_silent(false);
                }
                let values = call
                    .event_outputs
                    .iter()
                    .chain(call.event_in_place.iter().map(|port| &port.output));
                for (value, port) in values.zip(state.ports.iter()) {
                    value.set_len(port.len());
                }
            }
            Fused::Panicked(payload) => {
                let record = match payload.site() {
                    Some(site) => Record::from_panic("tutti_graph", &site),
                    None => Record::new(Level::ERROR, "tutti_graph", "a node panicked"),
                };
                tutti_rt_log::log(record);
                node.writers.panicked.set(true);
                node.at_rest = false;
                // The payload is kept, so the audio thread frees none.
                node.payload = Some(payload);
                Self::silence_outputs(call);
            }
            // A second panic needs a second call of the node at once, which the node's cell
            // refuses: the cell panics by name before the body runs. The payload is kept beside
            // the first, never freed here.
            Fused::AlsoPanicked(payload) => {
                node.later_payload = Some(payload);
                Self::silence_outputs(call);
            }
            Fused::Skipped => {
                node.at_rest = false;
                Self::silence_outputs(call);
            }
        }
        // The events a push refused count whether or not the call returned.
        let refused: u64 = state.ports.iter().map(|port| port.rate().refused()).sum();
        if refused > state.counted {
            node.writers.refused_events.add(refused - state.counted);
            state.counted = refused;
        }
        // The records the node logged, and its panic's, go into the participant's channel.
        participant.sender.flush(call.key.get(), block.start.get());
    }

    /// The copy of an audio value: a silent input is a silent copy, and nothing is written.
    fn duplicate_audio(&self, input: &AudioIn, output: &AudioValue, frames: Samples) {
        let silent = input.is_silent();
        output.set_silent(silent);
        if silent {
            return;
        }
        let silence = self.audio.borrow(self.silence.clone());
        let source = self.borrow_audio(input);
        let source = self.input_planes(&source, &silence);
        let mut samples = self.audio.borrow_mut(output.range.clone());
        let mut target = planes_mut(&mut samples, output.channels);
        for (dst, src) in target.iter_mut().zip(source.iter()) {
            copy_frames(dst, src, frames);
        }
    }

    /// The copy of an event value: its events, in order. The output's rate is the input's, so it
    /// holds every event.
    fn duplicate_events(&self, input: &EventIn, output: &EventValue) {
        let Some(events) = self.borrow_events(input) else {
            output.set_len(0);
            return;
        };
        let mut slots = self.events.borrow_mut(output.slots.clone());
        let len = events.len().min(slots.len());
        for (slot, event) in slots.iter_mut().zip(events.iter()) {
            *slot = *event;
        }
        output.set_len(len);
    }

    /// The sum of the sound inputs, folded in the order of `inputs`: the first is copied and each
    /// later one added. A silent input is not added, as adding `+0.0` would turn `-0.0` into `+0.0`;
    /// with no sound input the output is silent and unwritten.
    fn sum_audio(&self, inputs: &[AudioValue], output: &AudioValue, frames: Samples) {
        let any = inputs.iter().any(|input| !input.is_silent());
        output.set_silent(!any);
        if !any {
            return;
        }
        let mut samples = self.audio.borrow_mut(output.range.clone());
        let mut target = planes_mut(&mut samples, output.channels);
        let mut first = true;
        for input in inputs.iter().filter(|input| !input.is_silent()) {
            let source = self.audio.borrow(input.range.clone());
            let source = planes(&source, input.channels);
            for (dst, src) in target.iter_mut().zip(source.iter()) {
                if first {
                    copy_frames(dst, src, frames);
                } else {
                    for (d, s) in dst.iter_mut().zip(src).take(frames.get()) {
                        *d += *s;
                    }
                }
            }
            first = false;
        }
    }

    /// The merge of the inputs' events into one sorted list. Events at one offset keep the order of
    /// `inputs`: each input is merged into what the earlier ones gave, from the back, so an event of
    /// a later input goes after the earlier events at its offset. The output's rate is the sum of
    /// the inputs', so its slots hold them all.
    fn sum_events(&self, inputs: &[EventValue], output: &EventValue) {
        let mut slots = self.events.borrow_mut(output.slots.clone());
        let mut len = 0usize;
        for input in inputs.iter().filter(|input| input.len() > 0) {
            let events = self.events.borrow(input.filled());
            let total = (len + events.len()).min(slots.len());
            let (mut a, mut b) = (len, events.len());
            let mut at = total;
            // Once the input is merged, the earlier events below `at` are already in place.
            while at > 0 && b > 0 {
                at -= 1;
                let from_input = match (a.checked_sub(1), b.checked_sub(1)) {
                    (Some(i), Some(j)) => match (slots.get(i), events.get(j)) {
                        (Some(x), Some(y)) => y.offset >= x.offset,
                        _ => false,
                    },
                    (None, Some(_)) => true,
                    _ => false,
                };
                let event = if from_input {
                    b -= 1;
                    events.get(b).copied()
                } else {
                    a -= 1;
                    slots.get(a).copied()
                };
                if let (Some(event), Some(slot)) = (event, slots.get_mut(at)) {
                    *slot = event;
                }
            }
            len = total;
        }
        output.set_len(len);
    }

    /// Feeds an audio line the block of `value`, or silence when it is silent: its memory is
    /// unwritten then.
    fn feed_audio(&self, value: &AudioValue, ring: &AudioRing<F>, block: Block<'_>) {
        let start = block.start.get();
        if value.is_silent() {
            ring.feed(start, block.frames.get(), None);
        } else {
            let samples = self.audio.borrow(value.range.clone());
            let source = planes(&samples, value.channels);
            ring.feed(start, block.frames.get(), Some(source));
        }
    }

    /// Feeds an event line the events of `value`.
    fn feed_events(
        &self,
        value: &EventValue,
        list: &EventList,
        length: usize,
        plan: Generation,
        block: Block<'_>,
    ) {
        let start = block.start.get();
        let lost = block.lost_line_events;
        if value.len() == 0 {
            list.feed(start, plan, length, &[], lost);
        } else {
            let events = self.events.borrow(value.filled());
            list.feed(start, plan, length, &events, lost);
        }
    }

    /// A tap of an audio line: silent, and unwritten, when no frame it reads may hold sound.
    fn delay_audio(
        &self,
        ring: &AudioRing<F>,
        length: usize,
        output: &AudioValue,
        block: Block<'_>,
    ) {
        let (start, frames) = (block.start.get(), block.frames.get());
        let sound = ring.has_sound(start, frames, length);
        output.set_silent(!sound);
        if sound {
            let mut samples = self.audio.borrow_mut(output.range.clone());
            let mut target = planes_mut(&mut samples, output.channels);
            ring.read(start, frames, length, &mut target);
        }
    }

    /// A tap of an event line: the events fed `length` frames before this block's frames.
    fn delay_events(
        &self,
        list: &EventList,
        length: usize,
        sent: Sent,
        output: &EventValue,
        block: Block<'_>,
    ) {
        let mut slots = self.events.borrow_mut(output.slots.clone());
        let (start, frames) = (block.start.get(), block.frames.get());
        let len = list.read(
            start,
            frames,
            length,
            sent,
            &mut slots,
            block.lost_line_events,
        );
        output.set_len(len);
    }

    /// Lends each graph output's view of the `frames` frames just rendered, at `offset` in the call.
    pub(crate) fn lend_outputs(
        &self,
        offset: Samples,
        frames: Samples,
        outputs: &mut impl FnMut(Samples, NodeKey, Planes<'_, F>),
    ) {
        let silence = self.audio.borrow(self.silence.clone());
        for output in &*self.outputs {
            let (key, read) = (&output.node, &output.read);
            let input = self.borrow_audio(read);
            let planes = self.input_planes(&input, &silence);
            let planes = planes.get_slice(..frames.get()).unwrap_or(planes);
            outputs(offset, *key, planes);
        }
    }
}

/// Copies the first `frames` frames of `src` over `dst`.
fn copy_frames<T: Copy>(dst: &mut [T], src: &[T], frames: Samples) {
    for (d, s) in dst.iter_mut().zip(src).take(frames.get()) {
        *d = *s;
    }
}
