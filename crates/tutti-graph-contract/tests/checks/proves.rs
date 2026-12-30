//! Nodes that once passed with a fault nobody could hear them by: a source that cuts itself, a
//! knob that is computed and never applied, a NaN held in a long delay, and a final call that
//! allocates.

use crate::pass;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use tutti_buffers::ChannelMap;
use tutti_events::Timed;
use tutti_graph_contract::{
    Change, Failure, Gap, Instance, Release, Shape, every_change_wakes, idle_is_honest,
    non_finite_input_does_not_latch, removal_ends_what_it_started, sound_between_silences,
};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, EventInput, EventOutput, EventWriter, FixedRate, Io,
    Node, PrepareContext, PrepareError, Processor, RenderConfig,
};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

/// The frames the source rings for after a note.
const RING: usize = 4_000;

/// A source with no signal input: a note starts a constant that lasts [`RING`] frames. It reports
/// idle in the first call that starts with `reports_after` of them played, and clears itself.
#[derive(Clone, Copy)]
struct Ring {
    reports_after: usize,
}

struct RingProcessor {
    reports_after: usize,
    left: usize,
    events: EventInput,
    out: AudioOutput,
}

impl Node<f32> for Ring {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let events = ports.event_input();
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = RingProcessor {
            reports_after: self.reports_after,
            left: 0,
            events,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl Processor<f32> for RingProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let note = io
            .event_input(self.events)
            .iter()
            .next()
            .map(|event| event.offset.get());
        let played = RING - self.left;
        let mut out = io.audio_output(self.out);
        for (frame, y) in out.plane_mut(0).iter_mut().enumerate() {
            if note == Some(frame) {
                self.left = RING;
            }
            *y = if self.left > 0 { 0.5 } else { 0.0 };
            self.left = self.left.saturating_sub(1);
        }
        // By what was played before the call, so that a report on time gives no sound with it.
        if note.is_none() && played >= self.reports_after {
            self.left = 0;
            io.report_idle();
        }
    }
}

fn ring(reports_after: usize) -> Result<(), Failure> {
    let make = move || Instance::<f32>::new(Ring { reports_after });
    let blocks = sound_between_silences(64, 120);
    idle_is_honest(make, Shape::new(0, 0), RenderConfig::default(), &blocks).map(drop)
}

#[test]
fn a_source_that_reports_idle_after_its_ring_passes() {
    pass(ring(RING));
}

#[test]
fn a_source_that_cuts_its_own_ring_is_caught() {
    let failure = ring(2_000).expect_err("it cuts itself");
    assert!(
        failure.to_string().contains("the tail is too short"),
        "{failure}"
    );
}

/// A mono gain that rests with its input, and takes a new level `after` frames of being called
/// with sound once it is written; never, where `after` is `usize::MAX`.
struct Slow {
    level: Arc<AtomicU32>,
    after: usize,
}

struct SlowProcessor {
    level: Arc<AtomicU32>,
    after: usize,
    read: u32,
    applied: f32,
    heard: usize,
    input: AudioInput,
    out: AudioOutput,
}

impl Node<f32> for Slow {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.audio_input(ChannelMap::MONO);
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = SlowProcessor {
            level: self.level.clone(),
            after: self.after,
            read: self.level.load(Ordering::Relaxed),
            applied: 1.0,
            heard: 0,
            input,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl Processor<f32> for SlowProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        self.read = self.level.load(Ordering::Relaxed);
        let level = f32::from_bits(self.read);
        let mut block = io.audio_block(self.input, self.out);
        let (input, mut out) = block.split();
        for (y, &x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            if level != self.applied && x != 0.0 {
                if self.heard >= self.after {
                    self.applied = level;
                } else {
                    self.heard += 1;
                }
            }
            *y = self.applied * x;
        }
        if input.plane(0).iter().all(|&x| x == 0.0) {
            io.report_idle();
        }
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.level.load(Ordering::Relaxed) != self.read
    }
}

fn slow(after: usize, reason: Option<&'static str>) -> Result<(), Failure> {
    let make = move || {
        let level = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
        let node = Slow {
            level: level.clone(),
            after,
        };
        let turn = move || level.store(0.25_f32.to_bits(), Ordering::Relaxed);
        let change = Change::new("level", turn);
        let change = match reason {
            Some(reason) => change.cannot_be_heard(reason),
            None => change,
        };
        (Instance::<f32>::new(node), vec![change])
    };
    let shape = Shape::new(1, 0);
    every_change_wakes(make, shape, 1, RenderConfig::default(), Gap::new(320), 0.0)
}

#[test]
fn a_change_that_is_never_applied_is_refused() {
    let failure = slow(usize::MAX, None).expect_err("nothing hears it");
    assert!(
        matches!(failure, Failure::Broke { .. }) && failure.to_string().contains("is not heard"),
        "{failure}"
    );
}

#[test]
fn a_change_that_is_said_not_to_be_heard_passes() {
    pass(slow(usize::MAX, Some("the node never applies it")));
}

#[test]
fn a_change_that_is_heard_and_said_not_to_be_is_refused() {
    let failure = slow(0, Some("it is, though")).expect_err("it is heard");
    assert!(failure.to_string().contains("and it is"), "{failure}");
}

#[test]
fn a_change_heard_a_quarter_of_a_second_late_is_listened_for() {
    pass(slow(8_000, None));
}

#[test]
fn a_change_heard_after_most_of_a_second_is_listened_for() {
    pass(slow(40_000, None));
}

/// A mono source that plays the level of its knob from each Note On to its Note Off.
struct Held {
    level: Arc<AtomicU32>,
}

struct HeldProcessor {
    level: Arc<AtomicU32>,
    read: u32,
    is_on: bool,
    events: EventInput,
    out: AudioOutput,
}

impl Node<f32> for Held {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let events = ports.event_input();
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = HeldProcessor {
            level: self.level.clone(),
            read: self.level.load(Ordering::Relaxed),
            is_on: false,
            events,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl Processor<f32> for HeldProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        self.read = self.level.load(Ordering::Relaxed);
        for event in io.event_input(self.events).iter() {
            // The status of a MIDI 2.0 channel voice message: 9 is a Note On.
            self.is_on = (event.value.words()[0] >> 20) & 0xf == 9;
        }
        let level = if self.is_on {
            f32::from_bits(self.read)
        } else {
            0.0
        };
        io.audio_output(self.out).plane_mut(0).fill(level);
        if !self.is_on {
            io.report_idle();
        }
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.level.load(Ordering::Relaxed) != self.read
    }
}

#[test]
fn the_events_of_a_case_are_given_again_when_the_sound_returns() {
    let make = || {
        let level = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
        let node = Held {
            level: level.clone(),
        };
        let turn = move || level.store(0.25_f32.to_bits(), Ordering::Relaxed);
        // One note, at the start, as a case that knows no length of silence writes it.
        let note = [
            Timed::new(Samples::new(8), Ump::masked(NOTE_ON)),
            Timed::new(Samples::new(96), Ump::masked(NOTE_OFF)),
        ];
        let instance = Instance::<f32>::new(node).with_events(0, note);
        (instance, vec![Change::new("level", turn)])
    };
    let shape = Shape::new(0, 0);
    pass(every_change_wakes(
        make,
        shape,
        1,
        RenderConfig::default(),
        Gap::new(320),
        0.0,
    ));
}

/// A mono echo of `DELAY` frames beside its dry path, with no feedback and no rest.
struct Echo;

const DELAY: usize = 72_000;

struct EchoProcessor {
    line: Vec<f32>,
    at: usize,
    input: AudioInput,
    out: AudioOutput,
}

impl Node<f32> for Echo {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.audio_input(ChannelMap::MONO);
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = EchoProcessor {
            line: vec![0.0; DELAY],
            at: 0,
            input,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl Processor<f32> for EchoProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let mut block = io.audio_block(self.input, self.out);
        let (input, mut out) = block.split();
        for (y, &x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            // The dry path is clean; the line keeps what it is given.
            let dry = if x.is_finite() { x } else { 0.0 };
            *y = dry + self.line[self.at];
            self.line[self.at] = x;
            self.at = (self.at + 1) % DELAY;
        }
    }
}

#[test]
fn a_nan_held_longer_than_a_second_is_caught_where_the_delay_is_named() {
    let make = || Instance::<f32>::new(Echo).with_longest_delay(Samples::new(DELAY));
    let failure = non_finite_input_does_not_latch(make, Shape::new(1, 0), RenderConfig::default())
        .expect_err("the NaN comes back");
    assert!(
        failure.to_string().contains("is still in the output"),
        "{failure}"
    );
}

/// An event node that sends nothing until it is removed or a wire of it is, and allocates then.
#[derive(Clone, Copy)]
struct Parting {
    in_end: bool,
    in_release: bool,
}

struct PartingProcessor {
    what: Parting,
    held: bool,
    events: EventInput,
    out: EventOutput,
}

impl Node<f32> for Parting {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let events = ports.event_input();
        let out = ports.event_output(FixedRate::new(8).expect("a rate"));
        ports.set_final_call(FixedRate::new(1).expect("a rate"));
        let processor = PartingProcessor {
            what: *self,
            held: false,
            events,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

const NOTE_ON: [u32; 4] = [0x4090_3C00, 0x8000_0000, 0, 0];
const NOTE_OFF: [u32; 4] = [0x4080_3C00, 0x8000_0000, 0, 0];

impl Processor<f32> for PartingProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let given = io.event_input(self.events).iter().next().is_some();
        if given && !self.held {
            self.held = true;
            let mut out = io.event_output(self.out);
            let _ = out.push_at(Samples::ZERO, Ump::masked(NOTE_ON));
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, f32>) {
        if self.what.in_end {
            drop(std::hint::black_box(vec![0_u8; 8]));
        }
        if self.held {
            let mut out = io.event_output(self.out);
            let _ = out.push_at(Samples::ZERO, Ump::masked(NOTE_OFF));
        }
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        if self.what.in_release {
            drop(std::hint::black_box(vec![0_u8; 8]));
        }
        if self.held {
            let _ = events.push_at(Samples::ZERO, Ump::masked(NOTE_OFF));
        }
    }
}

fn removed(what: Parting) -> Result<(), Failure> {
    let released = Release::NotesOff {
        input: vec![(10, Ump::masked(NOTE_ON))],
    };
    removal_ends_what_it_started(move || Box::new(what), &released, 2).map(drop)
}

#[test]
fn a_node_that_parts_without_allocating_passes() {
    pass(removed(Parting {
        in_end: false,
        in_release: false,
    }));
}

#[test]
fn an_allocation_in_end_is_caught() {
    let failure = removed(Parting {
        in_end: true,
        in_release: false,
    })
    .expect_err("end allocates");
    assert!(failure.to_string().contains("allocated"), "{failure}");
}

#[test]
fn an_allocation_in_release_is_caught() {
    let failure = removed(Parting {
        in_end: false,
        in_release: true,
    })
    .expect_err("release allocates");
    assert!(failure.to_string().contains("allocated"), "{failure}");
}
