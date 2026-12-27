//! The audio path of an instance: its operations, resolved by `Instance::new`, and what each does
//! in a block.
//!
//! An operation indexes nothing and looks nothing up: every range and cell it touches is in its
//! record. What can fail is a borrow of memory or of a node's state that the plan proves never
//! conflicts; the memory and the cell name the breach and panic rather than go on.

use crate::instance::{Arenas, Instance};
use crate::line::{AudioRing, EventList};
use crate::node::{NodeHandle, NodeState};
use crate::release::{Releases, Source, SourceBuffer};
use crate::renderer::Counters;
use crate::value::{AudioIn, AudioValue, EventIn, EventValue, Flags};
use arrayvec::ArrayVec;
use atomic_refcell::AtomicRefMut;
use std::sync::Arc;
use tutti_buffers::{ChannelCount, Float, Planes, PlanesMut};
use tutti_events::Timed;
use tutti_graph_memory::{Ref, RefMut};
use tutti_graph_node::{
    Arrival, Continuity, EventPortState, FixedRate, Io, MAX_PORTS_PER_KIND, OutputFrame, PortIndex,
    PortViews,
};
use tutti_graph_pool::{ExclusiveCell, TaskIndex};
use tutti_graph_spec::{GenerationRange, NodeKey};
use tutti_rt_log::{Level, Record, Sender};
use tutti_rt_panic::{Fused, Payload};
use tutti_rt_seqlock::Generation;
use tutti_ump::Ump;
use tutti_units::{Frame, Samples, Seconds};

/// One operation of a task, with everything it touches resolved.
pub(crate) enum ResolvedOperation<F: Float> {
    Call(ResolvedCall<F>),
    SumAudio {
        inputs: Box<[AudioValue]>,
        output: AudioValue,
    },
    SumEvents {
        inputs: Box<[EventValue]>,
        output: EventValue,
    },
    CopyAudio {
        input: AudioIn,
        output: AudioValue,
    },
    CopyEvents {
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
        generation: Generation,
    },
    /// A delay of an audio line, `length` frames back.
    DelayAudio {
        ring: Arc<AudioRing<F>>,
        length: usize,
        output: AudioValue,
    },
    /// A delay of an event line, `length` frames back, of the events of the plans in `generations`.
    DelayEvents {
        list: Arc<EventList>,
        length: usize,
        generations: GenerationRange,
        output: EventValue,
    },
}

/// The call of a node: its state, and the values of its ports in the order of its declaration.
pub(crate) struct ResolvedCall<F: Float> {
    pub(crate) key: NodeKey,
    pub(crate) node: NodeHandle<F>,
    pub(crate) arrival: Arrival,
    /// The releases of the node's final call, or `None` for a node with no final call.
    pub(crate) final_call: Option<FixedRate>,
    /// What makes another node under the key this same node.
    pub(crate) continuity: Option<Continuity>,
    /// How long the node's audio fades when it is removed.
    pub(crate) fade_out: Option<Samples>,
    pub(crate) audio: ResolvedPorts<AudioIn, AudioValue>,
    pub(crate) events: ResolvedPorts<EventIn, EventValue>,
    /// What the call keeps across blocks of this instance: one participant runs it at a time.
    pub(crate) state: ExclusiveCell<CallState>,
}

impl<F: Float> ResolvedCall<F> {
    /// Whether every input of the call is silent.
    fn has_silent_inputs(&self, flags: &Flags) -> bool {
        let (audio, events) = (&self.audio, &self.events);
        audio.inputs.iter().all(|input| input.is_silent(flags))
            && audio
                .in_place
                .iter()
                .all(|port| port.input.is_silent(flags))
            && events.inputs.iter().all(|input| input.is_silent(flags))
            && events
                .in_place
                .iter()
                .all(|port| port.input.len(flags) == 0)
    }
}

/// The values of a call's ports of one kind of signal, each list in the order of the node's
/// declaration: what an input reads, an output's value and an in-place port's pair.
pub(crate) struct ResolvedPorts<In, V> {
    pub(crate) inputs: Box<[In]>,
    pub(crate) outputs: Box<[V]>,
    pub(crate) in_place: Box<[InPlace<V>]>,
}

impl<In, V> ResolvedPorts<In, V> {
    /// The values the call writes: the outputs, then the in-place ports'.
    fn written(&self) -> impl Iterator<Item = &V> {
        self.outputs
            .iter()
            .chain(self.in_place.iter().map(|port| &port.output))
    }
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
    /// The ports of the call that checks a report of idle, one for each of `ports`: what that call
    /// pushes counts against their rates and no other. Empty in a release build.
    pub(crate) check_ports: Box<[EventPortState]>,
    pub(crate) refused_reported: u64,
}

/// What one participant keeps across the tasks it runs: the channel its nodes' records go into, and
/// the start frame of the block it last set the thread's log level for.
#[derive(Debug)]
pub(crate) struct Participant {
    pub(crate) sender: Sender,
    pub(crate) log_level_block: u64,
}

/// What every task of a block shares.
pub(crate) struct BlockContext<'a, F: Float> {
    pub(crate) start: Frame,
    pub(crate) frames: Samples,
    pub(crate) counters: &'a Counters,
    /// In the last block of an instance, the one that replaces it: a node with a final call that
    /// the next one does not call gets [`Processor::end`](tutti_graph_node::Processor::end).
    pub(crate) next: Option<&'a Instance<F>>,
    /// While removed nodes fade out: the instance that will replace this one and the frames
    /// faded so far.
    pub(crate) fading: Option<(&'a Instance<F>, u64)>,
}

// By hand: a derive would bound `F`, which the fields do not copy.
impl<F: Float> Clone for BlockContext<'_, F> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<F: Float> Copy for BlockContext<'_, F> {}

/// An audio input borrowed to read: a range of memory, or the silence buffer, at a width.
enum AudioBorrow<'a, F: Float + 'a> {
    Memory(Ref<'a, F>, ChannelCount),
    Silence(ChannelCount),
}

/// The slots of an event value, borrowed to read, and how many hold this block's events.
enum EventsRead<'a> {
    /// A value of the plan.
    Value {
        slots: Ref<'a, Timed<Ump>>,
        len: usize,
    },
    /// A sink's value with the releases of removed wires.
    Released {
        slots: AtomicRefMut<'a, Box<[Timed<Ump>]>>,
        len: usize,
    },
}

impl EventsRead<'_> {
    /// The events of the block, in order.
    fn as_slice(&self) -> &[Timed<Ump>] {
        match self {
            Self::Value { slots, len } => slots.get(..*len),
            Self::Released { slots, len } => slots.get(..*len),
        }
        .unwrap_or_default()
    }
}

/// An in-place port's memory, borrowed to write, and whether its input was silent.
struct InPlaceAudio<'a, F: Float> {
    samples: RefMut<'a, F>,
    silent: bool,
}

/// The memory a call borrows for its ports, each list in the order of the call's declaration.
struct Borrowed<'a, F: Float> {
    audio_in: ArrayVec<AudioBorrow<'a, F>, MAX_PORTS_PER_KIND>,
    audio_out: ArrayVec<RefMut<'a, F>, MAX_PORTS_PER_KIND>,
    audio_in_place: ArrayVec<InPlaceAudio<'a, F>, MAX_PORTS_PER_KIND>,
    event_in: ArrayVec<Option<EventsRead<'a>>, MAX_PORTS_PER_KIND>,
    event_out: ArrayVec<RefMut<'a, Timed<Ump>>, MAX_PORTS_PER_KIND>,
    event_in_place: ArrayVec<RefMut<'a, Timed<Ump>>, MAX_PORTS_PER_KIND>,
}

impl<F: Float> Borrowed<'_, F> {
    /// Whether the call of `call` left sound in an audio output or in-place port: a sample that is
    /// not zero in the first `frames` frames. An output marked in `marked` reads as silence
    /// whatever its memory holds. It reads at most each port's width times `frames` samples.
    fn has_sound(
        &self,
        call: &ResolvedCall<F>,
        marked: &[bool],
        mut rest: &[F],
        frames: Samples,
    ) -> bool {
        // Whether any channel reads other bits than its rest value. A marked output reads `+0.0`.
        let mut sound = |samples: &[F], channels: ChannelCount, marked: bool| {
            let (values, after) = rest.split_at(channels.count().min(rest.len()));
            rest = after;
            if marked {
                return values.iter().any(|&v| !same_bits(v, F::SILENCE));
            }
            planes(samples, channels)
                .iter()
                .zip(values)
                .any(|(plane, &v)| {
                    plane
                        .iter()
                        .take(frames.get())
                        .any(|&sample| !same_bits(sample, v))
                })
        };
        // Every port is looked at, since each takes its own channels' values.
        let mut any = false;
        let outputs = self.audio_out.iter().zip(&call.audio.outputs).zip(marked);
        for ((samples, value), &marked) in outputs {
            any |= sound(samples, value.channels, marked);
        }
        for (port, record) in self.audio_in_place.iter().zip(&call.audio.in_place) {
            any |= sound(&port.samples, record.output.channels, false);
        }
        any
    }

    const fn new() -> Self {
        Self {
            audio_in: ArrayVec::new_const(),
            audio_out: ArrayVec::new_const(),
            audio_in_place: ArrayVec::new_const(),
            event_in: ArrayVec::new_const(),
            event_out: ArrayVec::new_const(),
            event_in_place: ArrayVec::new_const(),
        }
    }
}

/// What a node's processing reported: how the call ended, whether the node is idle, and which of
/// its audio outputs it marked silent.
struct Processed {
    result: Fused<()>,
    idle: bool,
    audio_silent: ArrayVec<bool, MAX_PORTS_PER_KIND>,
}

/// Whole planes of the largest block over `samples`: a value's range is its width times that.
fn planes<F: Float>(samples: &[F], channels: ChannelCount) -> Planes<'_, F> {
    Planes::new(samples, channels).unwrap_or_else(|_| Planes::mono(&[]))
}

/// Scales the audio `call` wrote in this block by a ramp that reaches silence `length` frames
/// after the fade began, `faded` frames ago.
fn fade<F: Float>(
    call: &ResolvedCall<F>,
    borrowed: &mut Borrowed<'_, F>,
    frames: Samples,
    faded: u64,
    length: Samples,
) {
    let outputs = borrowed.audio_out.iter_mut().map(|samples| &mut **samples);
    let in_place = borrowed
        .audio_in_place
        .iter_mut()
        .map(|port| &mut *port.samples);
    let widths = call.audio.outputs.iter().map(|value| value.channels);
    let in_place_widths = call.audio.in_place.iter().map(|tie| tie.output.channels);
    let length = length.get() as u64;
    for (samples, channels) in outputs.zip(widths).chain(in_place.zip(in_place_widths)) {
        let mut planes = planes_mut(samples, channels);
        for channel in 0..channels.count() {
            let plane = planes.plane_mut(channel);
            for (frame, sample) in (faded + 1..).zip(plane.iter_mut().take(frames.get())) {
                let left = length.saturating_sub(frame);
                *sample = *sample * F::from_f32(left as f32 / length as f32);
            }
        }
    }
}

/// Writable whole planes over `samples`; see [`planes`].
fn planes_mut<F: Float>(samples: &mut [F], channels: ChannelCount) -> PlanesMut<'_, F> {
    match PlanesMut::new(samples, channels) {
        Ok(planes) => planes,
        Err(_) => PlanesMut::mono(&mut []),
    }
}

impl<F: Float> Arenas<F> {
    /// Borrows `value` to read: the silence buffer when it is silent, so the memory of a silent
    /// value, unwritten this block, is never read.
    fn borrow_value(&self, value: &AudioValue) -> AudioBorrow<'_, F> {
        if value.is_silent(&self.flags) {
            AudioBorrow::Silence(value.channels)
        } else {
            AudioBorrow::Memory(self.audio.borrow(&value.region), value.channels)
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
    fn borrow_events(&self, read: &EventIn) -> Option<EventsRead<'_>> {
        match read {
            EventIn::Value(value) if value.len(&self.flags) > 0 => Some(self.read_events(value)),
            _ => None,
        }
    }

    /// The events `value` holds this block: its whole region is borrowed, and the filled slots
    /// read.
    fn read_events(&self, value: &EventValue) -> EventsRead<'_> {
        EventsRead::Value {
            slots: self.events.borrow(&value.slots),
            len: value.filled(&self.flags),
        }
    }

    /// Gives every output of a skipped `call` what it reads: no event, and for audio the node's
    /// rest values, `rest`, over the block's `frames`. A value whose every channel rests at `+0.0`
    /// is marked silent, its memory untouched. One that does not is filled in every skipped block,
    /// since its memory is another value's between two of them.
    fn rest_outputs(&self, call: &ResolvedCall<F>, mut rest: &[F], frames: Samples) {
        for value in call.audio.written() {
            let channels = value.channels.count().min(rest.len());
            let (values, after) = rest.split_at(channels);
            rest = after;
            let silent = values.iter().all(|&v| same_bits(v, F::SILENCE));
            value.set_silent(&self.flags, silent);
            if silent {
                continue;
            }
            let mut samples = self.audio.borrow_mut(&value.region);
            let mut planes = planes_mut(&mut samples, value.channels);
            for (plane, &v) in planes.iter_mut().zip(values) {
                if let Some(frames) = plane.get_mut(..frames.get()) {
                    frames.fill(v);
                }
            }
        }
        for value in call.events.written() {
            value.set_len(&self.flags, 0);
        }
    }

    /// Marks every output of `call` silent, without touching its memory.
    fn silence_outputs(&self, call: &ResolvedCall<F>) {
        for value in call.audio.written() {
            value.set_silent(&self.flags, true);
        }
        for value in call.events.written() {
            value.set_len(&self.flags, 0);
        }
    }

    /// Borrows the memory of every port of `call`, in the order of its declaration. An output's
    /// audio is filled with NaN in a debug build: a node writes every frame of every output, and a
    /// frame it skips reads as NaN. An in-place port holds its input in its memory: a silent input
    /// was never written, so the memory is zeroed for the call.
    #[inline]
    fn borrow_ports(&self, call: &ResolvedCall<F>) -> Borrowed<'_, F> {
        let mut borrowed = Borrowed::new();
        for read in &call.audio.inputs {
            borrowed.audio_in.push(self.borrow_audio(read));
        }
        for value in &call.audio.outputs {
            let mut samples = self.audio.borrow_mut(&value.region);
            if cfg!(debug_assertions) {
                samples.fill(F::from_f32(f32::NAN));
            }
            borrowed.audio_out.push(samples);
        }
        for port in &call.audio.in_place {
            let silent = port.input.is_silent(&self.flags);
            let mut samples = self.audio.borrow_mut(&port.output.region);
            if silent {
                planes_mut(&mut samples, port.output.channels).silence();
            }
            borrowed
                .audio_in_place
                .push(InPlaceAudio { samples, silent });
        }
        for read in &call.events.inputs {
            borrowed.event_in.push(self.borrow_events(read));
        }
        for value in &call.events.outputs {
            borrowed
                .event_out
                .push(self.events.borrow_mut(&value.slots));
        }
        for port in &call.events.in_place {
            borrowed
                .event_in_place
                .push(self.events.borrow_mut(&port.output.slots));
        }
        borrowed
    }

    /// The copy of an audio value: a silent input is a silent copy, and nothing is written.
    fn copy_audio(&self, input: &AudioIn, output: &AudioValue, frames: Samples) {
        let silent = input.is_silent(&self.flags);
        output.set_silent(&self.flags, silent);
        if silent {
            return;
        }
        // The input is not silent, so its planes are memory and the silence buffer is not read.
        let source = self.borrow_audio(input);
        let source = self.input_planes(&source, &[]);
        let mut samples = self.audio.borrow_mut(&output.region);
        let mut target = planes_mut(&mut samples, output.channels);
        for (dst, src) in target.iter_mut().zip(source.iter()) {
            copy_frames(dst, src, frames);
        }
    }

    /// The copy of an event value: its events, in order. The output's rate is the input's, so it
    /// holds every event.
    fn copy_events(&self, input: &EventIn, output: &EventValue) {
        let Some(events) = self.borrow_events(input) else {
            output.set_len(&self.flags, 0);
            return;
        };
        let events = events.as_slice();
        let mut slots = self.events.borrow_mut(&output.slots);
        let len = events.len().min(slots.len());
        for (slot, event) in slots.iter_mut().zip(events) {
            *slot = *event;
        }
        output.set_len(&self.flags, len);
    }

    /// The sum of the sound inputs, folded in the order of `inputs`: the first is copied and each
    /// later one added. A silent input is left out of the fold, and when one is, `+0.0` is added to
    /// the result, so a `-0.0` becomes `+0.0` as adding the silent input's zeros would make it.
    /// With no sound input the output is silent and unwritten.
    fn sum_audio(&self, inputs: &[AudioValue], output: &AudioValue, frames: Samples) {
        let any = inputs.iter().any(|input| !input.is_silent(&self.flags));
        output.set_silent(&self.flags, !any);
        if !any {
            return;
        }
        let pad = inputs.iter().any(|input| input.is_silent(&self.flags));
        let mut samples = self.audio.borrow_mut(&output.region);
        let mut target = planes_mut(&mut samples, output.channels);
        let mut first = true;
        for input in inputs.iter().filter(|input| !input.is_silent(&self.flags)) {
            let source = self.audio.borrow(&input.region);
            let source = planes(&source, input.channels);
            for (dst, src) in target.iter_mut().zip(source.iter()) {
                if first && pad {
                    for (d, s) in dst.iter_mut().zip(src).take(frames.get()) {
                        *d = *s + F::ZERO;
                    }
                } else if first {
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
    /// `inputs`: each input is merged into what the earlier ones gave, from the back, so an event
    /// of a later input goes after the earlier events at its offset. The output's rate is the sum
    /// of the inputs', so its slots hold them all.
    fn sum_events(&self, inputs: &[EventValue], output: &EventValue) {
        let mut slots = self.events.borrow_mut(&output.slots);
        let mut len = 0usize;
        for input in inputs.iter().filter(|input| input.len(&self.flags) > 0) {
            let events = self.read_events(input);
            let events = events.as_slice();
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
        output.set_len(&self.flags, len);
    }

    /// Feeds an audio line the block of `value`, or silence when it is silent: its memory is
    /// unwritten then.
    fn feed_audio(&self, value: &AudioValue, ring: &AudioRing<F>, block: BlockContext<'_, F>) {
        let start = block.start.get();
        if value.is_silent(&self.flags) {
            ring.feed(start, block.frames.get(), None);
        } else {
            let samples = self.audio.borrow(&value.region);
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
        generation: Generation,
        block: BlockContext<'_, F>,
    ) {
        let start = block.start.get();
        let lost = &block.counters.lost_line_events;
        if value.len(&self.flags) == 0 {
            list.feed(start, generation, length, &[], lost);
        } else {
            let events = self.read_events(value);
            list.feed(start, generation, length, events.as_slice(), lost);
        }
    }

    /// A delay of an audio line: silent, and unwritten, when no frame it reads may hold sound.
    fn delay_audio(
        &self,
        ring: &AudioRing<F>,
        length: usize,
        output: &AudioValue,
        block: BlockContext<'_, F>,
    ) {
        let (start, frames) = (block.start.get(), block.frames.get());
        let sound = ring.has_sound(start, frames, length);
        output.set_silent(&self.flags, !sound);
        if sound {
            let mut samples = self.audio.borrow_mut(&output.region);
            let mut target = planes_mut(&mut samples, output.channels);
            ring.read(start, frames, length, &mut target);
        }
    }

    /// A delay of an event line: the events fed `length` frames before this block's frames.
    fn delay_events(
        &self,
        list: &EventList,
        length: usize,
        generations: GenerationRange,
        output: &EventValue,
        block: BlockContext<'_, F>,
    ) {
        let mut slots = self.events.borrow_mut(&output.slots);
        let (start, frames) = (block.start.get(), block.frames.get());
        let len = list.read(
            start,
            frames,
            length,
            generations,
            &mut slots,
            &block.counters.lost_line_events,
        );
        output.set_len(&self.flags, len);
    }
}

impl<F: Float> Instance<F> {
    /// Runs task `task` of the block `block` on the participant `participant`.
    pub(crate) fn run_task(
        &self,
        participant: &mut Participant,
        task: TaskIndex,
        block: BlockContext<'_, F>,
    ) {
        let Some(operations) = self.operations.task(task.get() as usize) else {
            return;
        };
        for operation in operations {
            match operation {
                ResolvedOperation::Call(call) => self.call(call, participant, block),
                ResolvedOperation::SumAudio { inputs, output } => {
                    self.arenas.sum_audio(inputs, output, block.frames)
                }
                ResolvedOperation::SumEvents { inputs, output } => {
                    self.arenas.sum_events(inputs, output)
                }
                ResolvedOperation::CopyAudio { input, output } => {
                    self.arenas.copy_audio(input, output, block.frames);
                }
                ResolvedOperation::CopyEvents { input, output } => {
                    self.arenas.copy_events(input, output)
                }
                ResolvedOperation::FeedAudio { value, ring } => {
                    self.arenas.feed_audio(value, ring, block)
                }
                ResolvedOperation::FeedEvents {
                    value,
                    list,
                    length,
                    generation,
                } => self
                    .arenas
                    .feed_events(value, list, *length, *generation, block),
                ResolvedOperation::DelayAudio {
                    ring,
                    length,
                    output,
                } => self.arenas.delay_audio(ring, *length, output, block),
                ResolvedOperation::DelayEvents {
                    list,
                    length,
                    generations,
                    output,
                } => self
                    .arenas
                    .delay_events(list, *length, *generations, output, block),
            }
        }
    }

    /// Calls a node over its ports. An idle node whose inputs are all silent is asked whether it
    /// [wakes](tutti_graph_node::Processor::wakes), and unless it does it is not called: its
    /// outputs are silent, and `process` and the memory of its outputs are untouched.
    ///
    /// A debug build checks a report of idle made over sound, and every report of a node with an
    /// event output or in-place event port: the block that would first skip the node calls it
    /// instead, on silent inputs and with no wake. The call counts as the skip it stands for, over
    /// event ports of its own, so whatever the node wrote is read as silence, its events are
    /// discarded and the rates of its ports are as a skip leaves them. A node that wrote sound or
    /// gave an event is counted and logged, with no panic: a panic allocates.
    ///
    /// A call is four steps: borrow the memory of its ports, process the node over views of them,
    /// publish what the node reported to its output values and metrics, and flush its log records.
    fn call(
        &self,
        call: &ResolvedCall<F>,
        participant: &mut Participant,
        block: BlockContext<'_, F>,
    ) {
        let arenas = &self.arenas;
        let mut node = call.node.lock();
        // Whether this is the node's final call, in the last block of an instance.
        let ending = call.final_call.filter(|_| {
            block
                .next
                .is_some_and(|next| !next.operations.carries_on(call))
        });
        // The ports whose removed wires the node releases, after this block's call: those of the
        // next instance, where it keeps the node.
        let releasing = block
            .next
            .filter(|next| next.operations.carries_on(call))
            .map_or(&[][..], |next| next.releases.sources_of(call.key));
        // Whether this call is the check of an idle node, in place of its skip.
        let mut checking = false;
        if ending.is_none()
            && releasing.is_empty()
            && node.idle
            && call.has_silent_inputs(&arenas.flags)
            && !self.has_releases(call, block)
        {
            let state = &mut *node;
            // The output frame a call in this block would be given.
            let output =
                OutputFrame::new(block.start, self.plan().alignment(), call.arrival).frame();
            match state
                .fuse
                .run(|| state.processor.wakes(output, block.frames))
            {
                Fused::Ran(true) => {}
                Fused::Ran(false) | Fused::Skipped if state.unchecked => checking = true,
                Fused::Ran(false) | Fused::Skipped => {
                    state.next_frame = None;
                    arenas.rest_outputs(call, state.rest_values(), block.frames);
                    block.counters.skipped.add(1);
                    return;
                }
                Fused::Panicked(payload) => {
                    record_panic(state, payload);
                    arenas.silence_outputs(call);
                    participant.sender.flush(call.key.get(), block.start.get());
                    return;
                }
                Fused::AlsoPanicked(payload) => {
                    state.later_payload = Some(payload);
                    arenas.silence_outputs(call);
                    return;
                }
            }
        }
        let mut borrowed = arenas.borrow_ports(call);
        // The silence buffer is claimed only for a call that reads it.
        let silence = borrowed
            .audio_in
            .iter()
            .any(|input| matches!(input, AudioBorrow::Silence(_)))
            .then(|| arenas.audio.borrow(&arenas.silence));
        let mut state = call.state.lock();
        let CallState {
            ports, check_ports, ..
        } = &mut *state;
        let ports = if checking { check_ports } else { ports };
        reset_event_ports(ports, call, &arenas.flags);
        self.merge_releases(call, &mut borrowed, ports, block);
        if let Some(releases) = ending {
            // The instance is not called again, so nothing takes the releases back.
            for port in ports.iter_mut() {
                port.limiter_mut().set_releases(releases);
            }
        }
        let refused_before = if checking { refused_count(ports) } else { 0 };

        let node = &mut *node;
        let start = web_time::Instant::now();
        let processed = self.process(
            call,
            node,
            &mut borrowed,
            ports,
            silence.as_deref().unwrap_or_default(),
            if checking {
                CallKind::Check
            } else if ending.is_some() {
                CallKind::End
            } else {
                CallKind::Process
            },
            block,
        );
        let elapsed = Seconds::new(start.elapsed().as_secs_f64());
        if let Some((next, faded)) = block.fading
            && let Some(length) = call.fade_out
            && !next.operations.carries_on(call)
        {
            fade(call, &mut borrowed, block.frames, faded, length);
        }
        let sound = cfg!(debug_assertions)
            && (checking || processed.idle)
            && borrowed.has_sound(
                call,
                &processed.audio_silent,
                node.rest_values(),
                block.frames,
            );
        if checking && matches!(processed.result, Fused::Ran(())) {
            // A push the rate refused is an event the node gave too.
            let gave_event =
                ports.iter().any(|port| !port.is_empty()) || refused_count(ports) > refused_before;
            if sound {
                record_idle_breach(node, "a node reported idle and wrote sound");
            } else if gave_event {
                record_idle_breach(node, "a node reported idle and gave an event");
            }
            node.unchecked = false;
            node.next_frame = None;
            // The call's claims on the outputs end before they are filled.
            drop(borrowed);
            arenas.rest_outputs(call, node.rest_values(), block.frames);
            block.counters.skipped.add(1);
        } else if ending.is_some() {
            // Its time is not one of a `process` call, so it is no weight of the node's.
            publish_outputs(call, arenas, node, ports, processed, None);
        } else {
            // One block's events say nothing of the next one's, so every report of a node that can
            // give one is checked.
            let gives_events = call.events.written().next().is_some();
            node.unchecked = sound || (cfg!(debug_assertions) && processed.idle && gives_events);
            publish_outputs(call, arenas, node, ports, processed, Some(elapsed));
            // A node that releases is never skipped, so never checked in this block.
            for source in releasing {
                release(node, source, &borrowed, ports, block);
            }
        }
        count_refused_events(node, &mut state);
        // The records the node logged, and its panic's, go into the participant's channel.
        participant.sender.flush(call.key.get(), block.start.get());
    }

    /// Processes, or in a final call ends, `node` over views of the `borrowed` ports and the event
    /// port states `ports`, and reports what it did.
    #[inline]
    fn process(
        &self,
        call: &ResolvedCall<F>,
        node: &mut NodeState<F>,
        borrowed: &mut Borrowed<'_, F>,
        ports: &mut [EventPortState],
        silence: &[F],
        kind: CallKind,
        block: BlockContext<'_, F>,
    ) -> Processed {
        let NodeState {
            processor,
            fuse,
            rest,
            next_frame,
            ..
        } = node;
        let (values, check_values) = rest.split_at_mut(rest.len() / 2);
        let rest = if matches!(kind, CallKind::Check) {
            check_values
        } else {
            values
        };
        rest.fill(F::SILENCE);
        let mut views = PortViews::<F>::new();
        for input in &borrowed.audio_in {
            let silent = matches!(input, AudioBorrow::Silence(_));
            let _ = views.push_audio_input(self.arenas.input_planes(input, silence), silent);
        }
        for (samples, value) in borrowed.audio_out.iter_mut().zip(&call.audio.outputs) {
            let _ = views.push_audio_output(planes_mut(samples, value.channels));
        }
        for (port, record) in borrowed.audio_in_place.iter_mut().zip(&call.audio.in_place) {
            let planes = planes_mut(&mut port.samples, record.output.channels);
            let _ = views.push_audio_in_place(planes, port.silent);
        }
        for events in &borrowed.event_in {
            let _ = views.push_event_input(events.as_ref().map_or(&[][..], EventsRead::as_slice));
        }
        let (out_ports, in_place_ports) = ports.split_at_mut(call.events.outputs.len());
        for (slots, port) in borrowed.event_out.iter_mut().zip(out_ports) {
            let _ = views.push_event_output(slots, port);
        }
        for (slots, port) in borrowed.event_in_place.iter_mut().zip(in_place_ports) {
            let _ = views.push_event_in_place(slots, port);
        }
        // A node made for other widths keeps no rest value, and reads silent when skipped.
        let lent = views.set_rest_slots(rest);
        debug_assert!(lent.is_ok(), "the node's slots are those of its ports");
        let output = OutputFrame::new(block.start, self.plan().alignment(), call.arrival)
            .following(*next_frame);
        *next_frame = Some(output.frame() + block.frames);
        let result = match Io::new(&mut views, block.frames, output) {
            Ok(mut io) => fuse.run(|| {
                if matches!(kind, CallKind::End) {
                    processor.end(&mut io);
                } else {
                    processor.process(&mut io);
                }
            }),
            Err(_) => Fused::Skipped,
        };
        Processed {
            result,
            idle: views.has_reported_idle(),
            audio_silent: views.audio_output_silent_flags().collect(),
        }
    }

    /// Whether a release of a removed wire reaches an event sink of `call` in this block.
    fn has_releases(&self, call: &ResolvedCall<F>, block: BlockContext<'_, F>) -> bool {
        let next = block.next.map(|next| &next.releases);
        if self.releases.is_empty() && next.is_none_or(Releases::is_empty) {
            return false;
        }
        let inputs = (0..call.events.inputs.len()).map(|port| (call.key, false, port));
        let in_place = (0..call.events.in_place.len()).map(|port| (call.key, true, port));
        inputs.chain(in_place).any(|sink| {
            self.releases.has_queued(sink, block.start, block.frames)
                || next.is_some_and(|next| next.has_written(sink, block.frames))
        })
    }

    /// Adds to the events each sink of `call` reads the releases of removed wires that arrive in
    /// this block: those still queued, and in the last block of the instance those the sources
    /// wrote in it. A wire's events come after the sink's own at the same offset.
    fn merge_releases<'a>(
        &'a self,
        call: &ResolvedCall<F>,
        borrowed: &mut Borrowed<'a, F>,
        ports: &mut [EventPortState],
        block: BlockContext<'a, F>,
    ) {
        let next = block.next.map(|next| &next.releases);
        if self.releases.is_empty() && next.is_none_or(Releases::is_empty) {
            return;
        }
        let arrive = |sink, slots: &mut [Timed<Ump>], len| {
            let len = self
                .releases
                .merge_queued(sink, slots, len, block.start, block.frames);
            next.map_or(len, |next| {
                next.merge_written(sink, slots, len, block.frames)
            })
        };
        let due = |sink| {
            self.releases.has_queued(sink, block.start, block.frames)
                || next.is_some_and(|next| next.has_written(sink, block.frames))
        };
        for (port, input) in borrowed.event_in.iter_mut().enumerate() {
            let sink = (call.key, false, port);
            if !due(sink) {
                continue;
            }
            // The next instance's list has the room of every wire that is due, its own and older.
            let scratch = next.and_then(|next| next.scratch(sink));
            let Some(mut slots) = scratch.or_else(|| self.releases.scratch(sink)) else {
                continue;
            };
            let own = input.as_ref().map_or(&[][..], EventsRead::as_slice);
            let len = own.len().min(slots.len());
            for (slot, event) in slots.iter_mut().zip(own) {
                *slot = *event;
            }
            let len = arrive(sink, &mut slots, len);
            *input = Some(EventsRead::Released { slots, len });
        }
        let outputs = call.events.outputs.len();
        for (port, (slots, state)) in borrowed
            .event_in_place
            .iter_mut()
            .zip(ports.iter_mut().skip(outputs))
            .enumerate()
        {
            let sink = (call.key, true, port);
            if due(sink) {
                let len = arrive(sink, slots, state.len());
                state.set_len(len);
            }
        }
    }

    /// Lends each graph output's view of the `frames` frames just rendered, at `offset` in the
    /// call.
    pub(crate) fn lend_outputs(
        &self,
        offset: Samples,
        frames: Samples,
        outputs: &mut impl FnMut(Samples, NodeKey, Planes<'_, F>),
    ) {
        let arenas = &self.arenas;
        for output in &*self.outputs {
            let (key, read) = (&output.node, &output.read);
            let input = arenas.borrow_audio(read);
            let silence = matches!(input, AudioBorrow::Silence(_))
                .then(|| arenas.audio.borrow(&arenas.silence));
            let silence = silence.as_deref().unwrap_or_default();
            let planes = arenas.input_planes(&input, silence);
            let planes = planes.get_slice(..frames.get()).unwrap_or(planes);
            outputs(offset, *key, planes);
        }
    }
}

/// The event port states of a call at the start of a block: an output's count is zero and an
/// in-place port's is the count of its input.
fn reset_event_ports<F: Float>(
    ports: &mut [EventPortState],
    call: &ResolvedCall<F>,
    flags: &Flags,
) {
    let outputs = call.events.outputs.len();
    for port in ports.iter_mut().take(outputs) {
        port.set_len(0);
    }
    for (port, in_place) in ports.iter_mut().skip(outputs).zip(&call.events.in_place) {
        port.set_len(in_place.input.len(flags));
    }
}

/// Makes the node release over the removed wires of `source`'s port, after its call of this block.
/// What it writes is moved to no earlier than the last event the port gave in the block.
fn release<F: Float>(
    node: &mut NodeState<F>,
    source: &Source,
    borrowed: &Borrowed<'_, F>,
    ports: &[EventPortState],
    block: BlockContext<'_, F>,
) {
    let position = source.port.index.position();
    let last = borrowed
        .event_out
        .get(position)
        .zip(ports.get(position))
        .and_then(|(slots, port)| slots.get(..port.len())?.last())
        .map_or(Samples::ZERO, |event| event.offset);
    let mut buffer = source.buffer.borrow_mut();
    let SourceBuffer { slots, port } = &mut *buffer;
    // The port holds no event, so its slots fit any block.
    let Ok(mut writer) = port.writer(slots, block.frames, block.start) else {
        return;
    };
    let NodeState {
        processor, fuse, ..
    } = node;
    match fuse.run(|| processor.release(source.port.index, &mut writer)) {
        Fused::Ran(()) => {
            for event in slots.iter_mut().take(port.len()) {
                event.offset = event.offset.max(last);
            }
        }
        Fused::Panicked(payload) => {
            port.set_len(0);
            record_panic(node, payload);
        }
        Fused::AlsoPanicked(payload) => {
            port.set_len(0);
            node.later_payload = Some(payload);
        }
        Fused::Skipped => {}
    }
    node.writers
        .refused_events
        .add(port.limiter().refused_count());
}

/// Writes what a call reported into its output values, or silences them when the node did not
/// return; `elapsed` is the time a `process` call took.
fn publish_outputs<F: Float>(
    call: &ResolvedCall<F>,
    arenas: &Arenas<F>,
    node: &mut NodeState<F>,
    ports: &[EventPortState],
    processed: Processed,
    elapsed: Option<Seconds>,
) {
    let flags = &arenas.flags;
    match processed.result {
        Fused::Ran(()) => {
            if let Some(elapsed) = elapsed {
                node.writers.last_call_time.set(elapsed);
            }
            node.idle = processed.idle;
            for (value, silent) in call.audio.outputs.iter().zip(processed.audio_silent) {
                value.set_silent(flags, silent);
            }
            for port in &call.audio.in_place {
                port.output.set_silent(flags, false);
            }
            for (value, port) in call.events.written().zip(ports) {
                value.set_len(flags, port.len());
            }
        }
        Fused::Panicked(payload) => {
            record_panic(node, payload);
            arenas.silence_outputs(call);
        }
        // A second panic needs a second call of the node at once, which the node's cell
        // refuses: the cell panics by name before the body runs. The payload is kept beside
        // the first, never freed here.
        Fused::AlsoPanicked(payload) => {
            node.later_payload = Some(payload);
            arenas.silence_outputs(call);
        }
        Fused::Skipped => {
            node.idle = false;
            arenas.silence_outputs(call);
        }
    }
}

/// Tells `node` that the renderer took the plan `generation`.
pub(crate) fn tell<F: Float>(node: &mut NodeState<F>, generation: Generation) {
    let NodeState {
        processor, fuse, ..
    } = node;
    match fuse.run(|| processor.adopted(generation)) {
        Fused::Ran(()) | Fused::Skipped => {}
        Fused::Panicked(payload) => record_panic(node, payload),
        Fused::AlsoPanicked(payload) => node.later_payload = Some(payload),
    }
}

/// Takes the first panic of a node, from `process` or `wakes`: logs it, marks the node's reading
/// and keeps the payload.
fn record_panic<F: Float>(node: &mut NodeState<F>, payload: Payload) {
    let record = match payload.site() {
        Some(site) => Record::from_panic("tutti_graph", &site),
        None => Record::new(Level::ERROR, "tutti_graph", "a node panicked"),
    };
    tutti_rt_log::log(record);
    node.writers.panicked.set(true);
    node.idle = false;
    // The payload is kept, so the audio thread frees none.
    node.payload = Some(payload);
}

/// Counts and logs, as `message`, a node that reported idle and, called in place of its skip,
/// wrote sound or gave an event.
fn record_idle_breach<F: Float>(node: &mut NodeState<F>, message: &'static str) {
    tutti_rt_log::log(Record::new(Level::ERROR, "tutti_graph", message));
    node.writers.idle_breaches.add(1);
}

/// The events the rates of `ports` have refused.
fn refused_count(ports: &[EventPortState]) -> u64 {
    ports
        .iter()
        .map(|port| port.limiter().refused_count())
        .sum()
}

/// Adds to the node's metrics the events a push refused since the last call, whether or not the
/// call returned.
fn count_refused_events<F: Float>(node: &mut NodeState<F>, state: &mut CallState) {
    let refused = refused_count(&state.ports);
    if refused > state.refused_reported {
        node.writers
            .refused_events
            .add(refused - state.refused_reported);
        state.refused_reported = refused;
    }
}

/// Whether two samples have the same bits, which tells `-0.0` from `+0.0`.
fn same_bits<F: Float>(a: F, b: F) -> bool {
    bytemuck::bytes_of(&a) == bytemuck::bytes_of(&b)
}

/// Which call of a node is made.
#[derive(Clone, Copy)]
enum CallKind {
    Process,
    /// The `process` a debug build makes in place of a first skip.
    Check,
    /// The final call.
    End,
}

/// Copies the first `frames` frames of `src` over `dst`.
fn copy_frames<T: Copy>(dst: &mut [T], src: &[T], frames: Samples) {
    for (d, s) in dst.iter_mut().zip(src).take(frames.get()) {
        *d = *s;
    }
}
