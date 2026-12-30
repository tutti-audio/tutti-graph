// The nodes the examples of this crate's docs check. A doc test includes this file, hidden, so
// that the lines a reader sees are the check's own. It is no module of the crate.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use tutti_buffers::ChannelMap;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, EventInput, Io, Node, PrepareContext, PrepareError,
    Processor,
};
use tutti_ump::{Message, Ump, midi2::ChannelVoice};
use tutti_units::{Frame, Samples};

/// A mono gain that stays at what it was built with.
#[derive(Clone, Copy)]
pub struct Gain(pub f32);

struct GainProcessor {
    gain: f32,
    input: AudioInput,
    out: AudioOutput,
}

impl Node<f32> for Gain {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.audio_input(ChannelMap::MONO);
        let out = ports.audio_output(ChannelMap::MONO);
        let gain = self.0;
        Ok((ports, Box::new(GainProcessor { gain, input, out })))
    }
}

impl Processor<f32> for GainProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let mut block = io.audio_block(self.input, self.out);
        let (input, mut out) = block.split();
        for (y, x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            *y = self.gain * *x;
        }
    }
}

/// A mono gate: a Note On opens it and a Note Off closes it. Its level is a knob the app turns.
pub struct Gate {
    pub level: Arc<AtomicU32>,
}

impl Gate {
    /// A gate at level 1, and its knob, which holds the bits of an `f32`.
    pub fn new() -> (Self, Arc<AtomicU32>) {
        let level = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
        (Self { level: level.clone() }, level)
    }
}

struct GateProcessor {
    level: Arc<AtomicU32>,
    /// The bits of the level the last call read.
    read: u32,
    is_open: bool,
    events: EventInput,
    input: AudioInput,
    out: AudioOutput,
}

impl Node<f32> for Gate {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let events = ports.event_input();
        let input = ports.audio_input(ChannelMap::MONO);
        let out = ports.audio_output(ChannelMap::MONO);
        let level = self.level.clone();
        let read = level.load(Ordering::Relaxed);
        let processor = GateProcessor { level, read, is_open: false, events, input, out };
        Ok((ports, Box::new(processor)))
    }
}

impl Processor<f32> for GateProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        self.read = self.level.load(Ordering::Relaxed);
        let level = f32::from_bits(self.read);
        // The changes of the gate in this block, at most one for each frame of it.
        let mut changes = [(Samples::ZERO, false); 8];
        let mut count = 0;
        for event in io.event_input(self.events).iter() {
            let is_open = match event.value.decode() {
                Ok(Message::Midi2ChannelVoice(_, ChannelVoice::NoteOn { .. })) => true,
                Ok(Message::Midi2ChannelVoice(_, ChannelVoice::NoteOff { .. })) => false,
                _ => continue,
            };
            if let Some(change) = changes.get_mut(count) {
                *change = (event.offset, is_open);
                count += 1;
            }
        }
        let mut block = io.audio_block(self.input, self.out);
        let (input, mut out) = block.split();
        let mut next = 0;
        for (frame, (y, x)) in out.plane_mut(0).iter_mut().zip(input.plane(0)).enumerate() {
            while next < count && changes[next].0.get() <= frame {
                self.is_open = changes[next].1;
                next += 1;
            }
            *y = if self.is_open { level * *x } else { 0.0 };
        }
        // With silence coming in there is silence going out, whatever the gate does.
        if input.plane(0).iter().all(|&x| x == 0.0) && count == 0 {
            io.report_idle();
        }
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.level.load(Ordering::Relaxed) != self.read
    }
}
