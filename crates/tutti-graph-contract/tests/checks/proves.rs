//! Nodes that once passed with a fault nobody could hear them by: a source that cuts itself, a
//! knob that is computed and never applied, a NaN held in a long delay, and a final call that
//! allocates.

use crate::pass;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use tutti_buffers::ChannelMap;
use tutti_events::Timed;
use tutti_graph_contract::{
    Change, Check, Failure, Gap, Instance, LatencyBy, Release, Shape,
    change_while_skipped_is_heard, check_node, every_change_wakes, every_control_input_is_read,
    idle_is_honest, non_finite_input_does_not_latch, output_does_not_depend_on_the_cut,
    removal_ends_what_it_started, sound_between_silences,
};
use tutti_graph_idle::Idle;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, EventInput, EventOutput, EventWriter, FixedRate, Io,
    Node, PrepareContext, PrepareError, Processor, RenderConfig,
};
use tutti_ump::Ump;
use tutti_units::{Frame, Latency, Samples, Tail};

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

#[test]
fn a_change_said_not_to_be_heard_is_listened_for_as_long_as_any_other() {
    let failure = slow(1_000, Some("it is, later")).expect_err("it is heard");
    assert!(failure.to_string().contains("and it is"), "{failure}");
}

/// The silent frames for which an [`AtTheEnd`] called all along still gives what it held.
const HELD_FOR: usize = 100 * 64;

/// A mono gain that rests with its input, and takes a new level where a sound ends: a release, of
/// a kind. Called in silence, it gives a trace under the floor for a while: what a node that rests
/// clears.
struct AtTheEnd {
    level: Arc<AtomicU32>,
}

struct AtTheEndProcessor {
    level: Arc<AtomicU32>,
    read: u32,
    applied: f32,
    sounding: bool,
    silent_for: usize,
    next: Frame,
    input: AudioInput,
    out: AudioOutput,
}

impl Node<f32> for AtTheEnd {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.audio_input(ChannelMap::MONO);
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = AtTheEndProcessor {
            level: self.level.clone(),
            read: self.level.load(Ordering::Relaxed),
            applied: 1.0,
            sounding: false,
            silent_for: HELD_FOR,
            next: Frame::ZERO,
            input,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl Processor<f32> for AtTheEndProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        self.read = self.level.load(Ordering::Relaxed);
        // Frames passed while it rested: it has cleared what it held.
        let first = io.output_frame();
        if first != self.next {
            self.silent_for = HELD_FOR;
        }
        self.next = first + io.block_frames();
        let mut block = io.audio_block(self.input, self.out);
        let (input, mut out) = block.split();
        let silent = input.plane(0).iter().all(|&x| x == 0.0);
        if silent && self.sounding {
            self.applied = f32::from_bits(self.read);
        }
        self.sounding = !silent;
        for (y, &x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            self.silent_for = if silent {
                (self.silent_for + 1).min(HELD_FOR)
            } else {
                0
            };
            *y = self.applied * x;
            if silent && self.silent_for < HELD_FOR {
                *y = 1e-7;
            }
        }
        if silent {
            io.report_idle();
        }
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.level.load(Ordering::Relaxed) != self.read
    }
}

#[test]
fn a_change_that_acts_where_a_sound_ends_is_listened_for() {
    let make = || {
        let level = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
        let node = AtTheEnd {
            level: level.clone(),
        };
        let turn = move || level.store(0.25_f32.to_bits(), Ordering::Relaxed);
        (Instance::<f32>::new(node), vec![Change::new("level", turn)])
    };
    let shape = Shape::new(1, 0);
    let config = RenderConfig::default();
    pass(every_change_wakes(
        make,
        shape,
        1,
        config,
        Gap::new(320),
        0.0,
    ));
}

/// A mono gain that rests with its input, and once its level is written stays awake for `frames`
/// of silence before it reports.
struct LongAfterAWrite {
    level: Arc<AtomicU32>,
    frames: usize,
}

struct LongAfterAWriteProcessor {
    level: Arc<AtomicU32>,
    read: u32,
    frames: usize,
    left: usize,
    input: AudioInput,
    out: AudioOutput,
}

impl Node<f32> for LongAfterAWrite {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.audio_input(ChannelMap::MONO);
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = LongAfterAWriteProcessor {
            level: self.level.clone(),
            read: self.level.load(Ordering::Relaxed),
            frames: self.frames,
            left: 0,
            input,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl Processor<f32> for LongAfterAWriteProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let read = self.level.load(Ordering::Relaxed);
        if read != self.read {
            (self.read, self.left) = (read, self.frames);
        }
        let mut block = io.audio_block(self.input, self.out);
        let (input, mut out) = block.split();
        for (y, &x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            *y = f32::from_bits(read) * x;
        }
        let silent = input.plane(0).iter().all(|&x| x == 0.0);
        let frames = input.plane(0).len();
        if silent {
            if self.left == 0 {
                io.report_idle();
            }
            self.left = self.left.saturating_sub(frames);
        }
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.level.load(Ordering::Relaxed) != self.read
    }
}

/// What the check of waking says of a [`LongAfterAWrite`] of `frames`.
fn not_skipped_again(frames: usize) -> String {
    let make = move || {
        let level = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
        let node = LongAfterAWrite {
            level: level.clone(),
            frames,
        };
        let turn = move || level.store(0.25_f32.to_bits(), Ordering::Relaxed);
        (Instance::<f32>::new(node), vec![Change::new("level", turn)])
    };
    let shape = Shape::new(1, 0);
    let config = RenderConfig::default();
    every_change_wakes(make, shape, 1, config, Gap::new(320), 0.0)
        .expect_err("it is awake when the sound comes")
        .to_string()
}

#[test]
fn a_tail_longer_than_the_check_gives_is_named_as_one() {
    let says = not_skipped_again(30_000);
    assert!(says.contains("longer than the check gives it"), "{says}");
}

#[test]
fn a_node_that_never_rests_again_is_named_as_one() {
    let says = not_skipped_again(usize::MAX);
    assert!(says.contains("keeps waking"), "{says}");
}

/// A source with no signal input: a note starts `frames` of a constant of 0.5, falling to nothing
/// over the last `fade` of them. It reports idle in the call in which the sound ends, and after.
#[derive(Clone, Copy)]
struct OneShot {
    frames: usize,
    fade: usize,
    /// The frames of the sound still to come when it first reports.
    early: usize,
}

struct OneShotProcessor {
    shot: OneShot,
    left: usize,
    events: EventInput,
    out: AudioOutput,
}

impl Node<f32> for OneShot {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let events = ports.event_input();
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = OneShotProcessor {
            shot: *self,
            left: 0,
            events,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl Processor<f32> for OneShotProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let note = io
            .event_input(self.events)
            .iter()
            .next()
            .map(|event| event.offset.get());
        for (frame, y) in io
            .audio_output(self.out)
            .plane_mut(0)
            .iter_mut()
            .enumerate()
        {
            if note == Some(frame) {
                self.left = self.shot.frames;
            }
            let fade = self.shot.fade.max(1);
            *y = 0.5 * (self.left.min(fade) as f32 / fade as f32);
            self.left = self.left.saturating_sub(1);
        }
        if self.left <= self.shot.early {
            io.report_idle();
        }
    }
}

#[test]
fn a_source_that_reports_idle_in_the_call_its_sound_ends_in_passes() {
    // Flat and faded; ending in a block of 64, at the end of one and a frame past it.
    let shots = [
        (3_000, 0),
        (3_000, 64),
        (3_000, 1_024),
        (64, 0),
        (100, 0),
        (4_096, 0),
        (4_097, 0),
    ];
    for (frames, fade) in shots {
        let make = move || {
            Instance::<f32>::new(OneShot {
                frames,
                fade,
                early: 0,
            })
        };
        let blocks = sound_between_silences(64, 120);
        let shape = Shape::new(0, 0);
        let honest = idle_is_honest(make, shape, RenderConfig::default(), &blocks);
        assert!(honest.is_ok(), "{frames} frames, fade {fade}: {honest:?}");
    }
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

/// Noise in, and on two outputs: the input on the first, and nothing on the second.
struct OneStuck;

struct OneStuckProcessor {
    input: AudioInput,
    outputs: [AudioOutput; 2],
}

impl Node<f32> for OneStuck {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.audio_input(ChannelMap::MONO);
        let outputs = [(); 2].map(|()| ports.audio_output(ChannelMap::MONO));
        Ok((ports, Box::new(OneStuckProcessor { input, outputs })))
    }
}

impl Processor<f32> for OneStuckProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let [first, second] = self.outputs;
        {
            let mut block = io.audio_block(self.input, first);
            let (input, mut out) = block.split();
            out.plane_mut(0).copy_from_slice(input.plane(0));
        }
        io.audio_output(second).plane_mut(0).fill(0.0);
    }
}

fn one_stuck(named: Option<usize>) -> Result<(), Failure> {
    let make = move || {
        let case = Instance::<f32>::new(OneStuck);
        match named {
            Some(port) => case.with_silent_output(port, 0, "it is never written"),
            None => case,
        }
    };
    output_does_not_depend_on_the_cut(make, Shape::new(1, 0), RenderConfig::default())
}

#[test]
fn an_output_stuck_at_zero_is_refused_unless_it_is_named() {
    let failure = one_stuck(None).expect_err("the second output says nothing");
    assert!(
        failure
            .to_string()
            .contains("audio output 1 is exact zeros"),
        "{failure}"
    );
    let failure = one_stuck(Some(0)).expect_err("the first output sounds");
    assert!(failure.to_string().contains("and it sounds"), "{failure}");
    pass(one_stuck(Some(1)));
}

/// It plays on if called, and its report is a few frames early: in blocks of 64 the sound ends
/// before the report is read.
#[test]
fn a_source_that_reports_idle_before_its_sound_ends_is_caught() {
    let make = || {
        Instance::<f32>::new(OneShot {
            frames: 3_000,
            fade: 0,
            early: 4,
        })
    };
    let blocks = sound_between_silences(64, 120);
    let shape = Shape::new(0, 0);
    let failure = idle_is_honest(make, shape, RenderConfig::default(), &blocks)
        .expect_err("its last frames are lost where it is skipped");
    assert!(
        failure.to_string().contains("the tail is too short"),
        "{failure}"
    );
}

/// Where a [`Levelled`] reads its control input.
#[derive(Clone, Copy)]
enum Reads {
    Never,
    Always,
    /// Where it is past this level, above it if it is positive and below it if not.
    Past(f32),
}

/// A mono gain with a control input for its level.
#[derive(Clone, Copy)]
struct Levelled {
    reads: Reads,
}

struct LevelledProcessor {
    reads: Reads,
    input: AudioInput,
    level: AudioInput,
    out: AudioOutput,
}

impl Node<f32> for Levelled {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.audio_input(ChannelMap::MONO);
        let level = ports.audio_input(ChannelMap::MONO);
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = LevelledProcessor {
            reads: self.reads,
            input,
            level,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl Processor<f32> for LevelledProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let reads = self.reads;
        let (inputs, mut outputs) = io.audio();
        let input = inputs.get(self.input);
        let level = inputs.get(self.level);
        let mut out = outputs.get_mut(self.out);
        for (frame, y) in out.plane_mut(0).iter_mut().enumerate() {
            let x = input.plane(0)[frame];
            let at = level.plane(0)[frame];
            let is_read = match reads {
                Reads::Never => false,
                Reads::Always => true,
                Reads::Past(limit) if limit > 0.0 => at > limit,
                Reads::Past(limit) => at < limit,
            };
            // Read only where there is sound to move.
            let added = if is_read && x != 0.0 { at } else { 0.0 };
            *y = x * (1.0 + added);
        }
    }
}

/// The check of a [`Levelled`] whose case names control input `unread`.
fn levelled(reads: Reads, unread: Option<usize>) -> Result<(), Failure> {
    let make = move || {
        let case = Instance::<f32>::new(Levelled { reads });
        match unread {
            Some(input) => case.with_unread_control_input(input, "it is a test's"),
            None => case,
        }
    };
    every_control_input_is_read(make, Shape::new(1, 1), RenderConfig::default())
}

fn refused(result: Result<(), Failure>, says: &str) {
    let failure = result.expect_err(says);
    assert!(failure.to_string().contains(says), "{failure}");
}

#[test]
fn a_control_input_read_while_the_node_sounds_is_read() {
    pass(levelled(Reads::Always, None));
}

#[test]
fn a_control_input_that_is_never_read_is_refused_unless_it_is_named() {
    refused(levelled(Reads::Never, None), "moves nothing");
    pass(levelled(Reads::Never, Some(0)));
    refused(
        levelled(Reads::Never, Some(1)),
        "the shape has 1 control inputs",
    );
}

#[test]
fn a_control_input_named_as_unread_that_moves_the_output_is_refused() {
    refused(levelled(Reads::Always, Some(0)), "and it moves the output");
}

#[test]
fn a_control_input_that_acts_only_past_a_high_level_is_read() {
    pass(levelled(Reads::Past(0.5), None));
    pass(levelled(Reads::Past(-0.75), None));
}

#[test]
fn a_plane_named_as_silent_that_the_node_does_not_declare_is_refused() {
    let make = || Instance::<f32>::new(OneStuck).with_silent_output(2, 0, "there is none");
    refused(
        output_does_not_depend_on_the_cut(make, Shape::new(1, 0), RenderConfig::default()),
        "the node declares no such plane",
    );
}

/// A source of events alone: 200 frames after a note it sends one, and it reports idle from the
/// call in which `reports_after` of them have passed.
#[derive(Clone, Copy)]
struct Chime {
    reports_after: usize,
}

struct ChimeProcessor {
    reports_after: usize,
    since: usize,
    events: EventInput,
    out: EventOutput,
}

impl Node<f32> for Chime {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let events = ports.event_input();
        let out = ports.event_output(FixedRate::new(8).expect("a rate"));
        let processor = ChimeProcessor {
            reports_after: self.reports_after,
            since: usize::MAX,
            events,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl Processor<f32> for ChimeProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let note = io
            .event_input(self.events)
            .iter()
            .next()
            .map(|event| event.offset.get());
        let mut chime = None;
        for frame in 0..io.block_frames().get() {
            if note == Some(frame) {
                self.since = 0;
            }
            if self.since == 200 {
                chime = Some(frame);
            }
            self.since = self.since.saturating_add(1);
        }
        if let Some(frame) = chime {
            let mut out = io.event_output(self.out);
            let _ = out.push_at(Samples::new(frame), Ump::masked(NOTE_ON));
        }
        if self.since >= self.reports_after {
            io.report_idle();
        }
    }
}

#[test]
fn a_source_whose_report_loses_an_event_is_caught() {
    let chime = |reports_after| {
        let make = move || Instance::<f32>::new(Chime { reports_after });
        let blocks = sound_between_silences(64, 120);
        idle_is_honest(make, Shape::new(0, 0), RenderConfig::default(), &blocks).map(|_| ())
    };
    pass(chime(201));
    refused(chime(196), "in blocks of 1 frame");
}

#[test]
fn a_source_with_a_long_sound_that_reports_idle_a_few_frames_early_is_caught() {
    for (frames, silent) in [(131_100, 2_200), (480_000, 7_700)] {
        for early in [0, 1, 4] {
            let make = move || {
                Instance::<f32>::new(OneShot {
                    frames,
                    fade: 0,
                    early,
                })
            };
            let blocks = sound_between_silences(64, silent);
            let shape = Shape::new(0, 0);
            let result = idle_is_honest(make, shape, RenderConfig::default(), &blocks).map(|_| ());
            if early == 0 {
                pass(result);
            } else {
                refused(result, "the tail is too short");
            }
        }
    }
}

/// A mono gain that rings with a constant for `tail` frames once its input stops, and reports
/// idle when `early` of them are still to come.
struct Lingers {
    tail: usize,
    early: usize,
    level: Arc<AtomicU32>,
}

struct LingersProcessor {
    tail: usize,
    early: usize,
    level: Arc<AtomicU32>,
    read: u32,
    /// The frames of silence since the last sound, or `None` before the first.
    silent: Option<usize>,
    input: AudioInput,
    out: AudioOutput,
}

impl Node<f32> for Lingers {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.audio_input(ChannelMap::MONO);
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = LingersProcessor {
            tail: self.tail,
            early: self.early,
            level: self.level.clone(),
            read: self.level.load(Ordering::Relaxed),
            silent: None,
            input,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl Processor<f32> for LingersProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        self.read = self.level.load(Ordering::Relaxed);
        let level = f32::from_bits(self.read);
        {
            let mut block = io.audio_block(self.input, self.out);
            let (input, mut out) = block.split();
            for (y, &x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
                *y = level * x;
                // Silence as a level, so that the floor a check gives in place of zero is silence.
                if x.abs() > 1e-9 {
                    self.silent = Some(0);
                } else if let Some(silent) = &mut self.silent {
                    if *silent < self.tail {
                        *y = 0.5;
                    }
                    *silent = silent.saturating_add(1);
                }
            }
        }
        if self
            .silent
            .is_none_or(|silent| silent >= self.tail - self.early)
        {
            io.report_idle();
        }
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.level.load(Ordering::Relaxed) != self.read
    }
}

fn lingers(tail: usize, early: usize) -> (Instance<f32>, Vec<Change>) {
    let level = Arc::new(AtomicU32::new(0.5_f32.to_bits()));
    let node = Lingers {
        tail,
        early,
        level: level.clone(),
    };
    let turn = move || level.store(0.25_f32.to_bits(), Ordering::Relaxed);
    (Instance::new(node), vec![Change::new("level", turn)])
}

#[test]
fn a_long_tail_that_reports_idle_a_few_frames_early_is_caught() {
    let honest = |early| {
        let make = move || lingers(480_000, early).0;
        let blocks = sound_between_silences(64, 7_700);
        idle_is_honest(make, Shape::new(1, 0), RenderConfig::default(), &blocks).map(|_| ())
    };
    pass(honest(0));
    refused(honest(4), "the tail is too short");
}

/// The longest silence listed is for a tail that the shorter ones do not reach, where no check of
/// idle reports has said how long the tail is.
#[test]
fn a_node_that_rests_only_in_the_longest_silence_is_checked_for_waking() {
    let report = check_node(Shape::new(1, 0), LatencyBy::Onset, || lingers(400_000, 0).0)
        .changes(0.0, || lingers(400_000, 0))
        .leave_out(Check::Idle, "it is what measures the tail")
        .run();
    let report = pass(report);
    assert!(report.ran.contains(&Check::Wakes), "{report:?}");
}

/// A source with a knob: a note that finds it quiet starts `frames` of a constant. Where
/// `latched`, the knob is the level of the notes it starts. Where not, it moves the level of a
/// note that is sounding and of no other.
struct Bent {
    frames: usize,
    latched: bool,
    knob: Arc<AtomicU32>,
}

struct BentProcessor {
    frames: usize,
    latched: bool,
    knob: Arc<AtomicU32>,
    read: u32,
    level: f32,
    left: usize,
    events: EventInput,
    out: AudioOutput,
}

impl Node<f32> for Bent {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let events = ports.event_input();
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = BentProcessor {
            frames: self.frames,
            latched: self.latched,
            knob: self.knob.clone(),
            read: self.knob.load(Ordering::Relaxed),
            level: 1.0,
            left: 0,
            events,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl Processor<f32> for BentProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let knob = self.knob.load(Ordering::Relaxed);
        if knob != self.read {
            self.read = knob;
            if !self.latched && self.left > 0 {
                self.level = f32::from_bits(knob);
            }
        }
        let note = io
            .event_input(self.events)
            .iter()
            .next()
            .map(|event| event.offset.get());
        for (frame, y) in io
            .audio_output(self.out)
            .plane_mut(0)
            .iter_mut()
            .enumerate()
        {
            if note == Some(frame) && self.left == 0 {
                self.left = self.frames;
                self.level = if self.latched {
                    f32::from_bits(knob)
                } else {
                    1.0
                };
            }
            *y = if self.left > 0 { 0.5 * self.level } else { 0.0 };
            self.left = self.left.saturating_sub(1);
        }
        if self.left == 0 {
            io.report_idle();
        }
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.knob.load(Ordering::Relaxed) != self.read
    }
}

fn bent(frames: usize, latched: bool) -> Result<(), Failure> {
    let make = move || {
        let knob = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
        let node = Bent {
            frames,
            latched,
            knob: knob.clone(),
        };
        let turn = move || knob.store(0.25_f32.to_bits(), Ordering::Relaxed);
        let change = Change::new("level", turn);
        let change = if latched {
            change
        } else {
            change.cannot_be_heard("no note sounds where the node sleeps")
        };
        (Instance::<f32>::new(node), vec![change])
    };
    check_node(
        Shape::new(0, 0),
        LatencyBy::NotRead("it is a source"),
        move || make().0,
    )
    .changes(0.0, make)
    .run()
    .map(|_| ())
}

#[test]
fn a_long_one_shot_with_a_knob_is_judged_where_it_rests() {
    for frames in [30_000, 100_000] {
        for latched in [true, false] {
            let result = bent(frames, latched);
            assert!(
                result.is_ok(),
                "{frames} frames, latched {latched}: {result:?}"
            );
        }
    }
}

/// A mono gain that takes its level at every 16th frame, as a node that reads its cells on a grid
/// does, and rests with its input. A call with no such point leaves a written level unread.
struct OnGrid {
    level: Arc<AtomicU32>,
    /// Whether it tells [`Idle`] that a level it has read is still to be taken.
    tells: bool,
    /// The frames the output is late, which the node declares.
    late: usize,
}

struct OnGridProcessor {
    level: Arc<AtomicU32>,
    tells: bool,
    /// The level last read, which the node no longer wakes for.
    read: u32,
    applied: u32,
    idle: Idle,
    /// The samples on their way out, as many as the output is late.
    line: Box<[f32]>,
    next: usize,
    input: AudioInput,
    out: AudioOutput,
}

impl Node<f32> for OnGrid {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.audio_input(ChannelMap::MONO);
        let out = ports.audio_output(ChannelMap::MONO);
        let level = self.level.load(Ordering::Relaxed);
        let latency = Latency::new(Samples::new(self.late)).expect("a short latency");
        ports.set_latency(latency);
        let processor = OnGridProcessor {
            level: self.level.clone(),
            tells: self.tells,
            read: level,
            applied: level,
            idle: Idle::new(latency, Tail::None),
            line: vec![0.0; self.late].into(),
            next: 0,
            input,
            out,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl Processor<f32> for OnGridProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let quiet = io.audio_input_is_silent(self.input);
        let (first, frames) = (io.output_frame().get(), io.block_frames());
        self.idle.start_block(io.output_frame(), frames);
        let mut block = io.audio_block(self.input, self.out);
        let (input, mut out) = block.split();
        for (frame, (y, &x)) in (first..).zip(out.plane_mut(0).iter_mut().zip(input.plane(0))) {
            if frame % 16 == 0 {
                self.read = self.level.load(Ordering::Relaxed);
                self.applied = self.read;
            }
            *y = f32::from_bits(self.applied) * x;
            if let Some(held) = self.line.get_mut(self.next) {
                core::mem::swap(held, y);
                self.next = (self.next + 1) % self.line.len();
            }
        }
        // What is at rest next is read, a point of the grid in the call or not.
        if quiet {
            self.read = self.level.load(Ordering::Relaxed);
            self.idle
                .set_ramping(self.tells && self.read != self.applied);
        }
        if self.idle.rest_runner(
            quiet,
            frames,
            &mut self.line,
            |line| line.iter().all(|&held| held == 0.0),
            |line| line.fill(0.0),
        ) {
            io.report_idle();
        }
    }

    fn wakes(&mut self, _: Frame, _: Samples) -> bool {
        self.level.load(Ordering::Relaxed) != self.read
    }
}

fn on_grid_node(tells: bool, late: usize) -> (OnGrid, impl FnOnce() + 'static) {
    let level = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
    let node = OnGrid {
        level: level.clone(),
        tells,
        late,
    };
    let turn = move || level.store(0.25_f32.to_bits(), Ordering::Relaxed);
    (node, turn)
}

fn on_grid(tells: bool, late: usize) -> Result<(), Failure> {
    let make = move || {
        let (node, turn) = on_grid_node(tells, late);
        (Instance::<f32>::new(node), vec![Change::new("level", turn)])
    };
    let shape = Shape::new(1, 0);
    every_change_wakes(make, shape, 1, RenderConfig::default(), Gap::new(320), 0.0)
}

/// As [`on_grid`], for the check of one write, with the `after` blocks of sound that hear it.
fn on_grid_alone(tells: bool, late: usize, after: usize) -> Result<(), Failure> {
    let make = move || {
        let (node, turn) = on_grid_node(tells, late);
        (Instance::<f32>::new(node), turn)
    };
    let gap = Gap::new(320).with_after(after);
    let shape = Shape::new(1, 0);
    change_while_skipped_is_heard(make, shape, RenderConfig::default(), gap, 0.0)
}

/// The latencies of the node on a grid: none, one within the calls of a check, and one far past the
/// sound a check plays where it is not told of it.
const LATE: [usize; 3] = [0, 240, 3_000];

fn assert_refused_in_a_short_call(result: Result<(), Failure>, late: usize) {
    let failure = result.expect_err("the level is lost until sound comes");
    assert!(
        matches!(failure, Failure::Broke { .. })
            && failure.to_string().contains("in a call of 1 frames"),
        "{late} frames late: {failure}"
    );
}

/// Its blocks of 64 frames each hold a point of the grid, so only the short calls find a level that
/// is read, not taken and then slept on.
#[test]
fn a_level_read_in_a_call_without_its_point_and_slept_on_is_refused() {
    for late in LATE {
        assert_refused_in_a_short_call(on_grid(false, late), late);
        // Told of the latency, by as much sound as covers it.
        let after = 4 + late.div_ceil(64);
        assert_refused_in_a_short_call(on_grid_alone(false, late, after), late);
    }
}

/// With too little sound after the silence to hear the write, the check of one write says so.
#[test]
fn a_late_node_with_too_little_sound_after_the_write_is_not_passed() {
    let failure = on_grid_alone(false, 3_000, 4).expect_err("nothing is compared");
    assert!(
        matches!(failure, Failure::NothingExercised { .. }),
        "{failure}"
    );
}

#[test]
fn a_node_that_is_called_until_its_level_is_taken_passes() {
    for late in LATE {
        pass(on_grid(true, late));
        pass(on_grid_alone(true, late, 4 + late.div_ceil(64)));
    }
}
