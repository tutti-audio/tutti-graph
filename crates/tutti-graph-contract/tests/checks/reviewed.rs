//! Nodes written from the crate's documentation alone, each of which showed a check wrong or a
//! report that said more than was proven.

use crate::pass;
use tutti_buffers::ChannelMap;
use tutti_buffers::MaxBlock;
use tutti_graph_contract::{
    Change, Check, Failure, Instance, LatencyBy, Shape, check_node,
    first_call_equals_silence_before, idle_is_honest, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, sound_between_silences,
    writes_every_output_sample,
};
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, EventInput, EventOutput, EventWriter, FixedRate, Io,
    Node, PrepareContext, PrepareError, Processor, RenderConfig, RenderMode,
};
use tutti_ump::Ump;
use tutti_units::{SampleRate, Samples};

type Built = Result<(Declaration, Box<dyn Processor<f32>>), PrepareError>;

const EFFECT: Shape = Shape::new(1, 0);
const SOURCE: Shape = Shape::new(0, 0);
const BY_NOTES: LatencyBy = LatencyBy::NotRead("its output depends on its notes");
const BY_TIME: LatencyBy = LatencyBy::NotRead("its delay is its sound, not a latency");

/// What an effect of one audio input and one output does with a block.
trait Effect: Send + 'static {
    fn run(&mut self, input: &[f32], output: &mut [f32]);

    /// Whether silence in means silence out from now on.
    fn rests(&self) -> bool {
        false
    }

    /// Empties what it holds, as a node does before it reports idle.
    fn clear(&mut self) {}

    /// Whether it reports from what its samples say, marked silent or not.
    fn hears_by_its_samples(&self) -> bool {
        false
    }
}

struct One<E>(Option<E>);

struct OneProcessor<E> {
    effect: E,
    input: AudioInput,
    out: AudioOutput,
}

impl<E: Effect> Node<f32> for One<E> {
    fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Built {
        let mut ports = Declaration::new();
        let input = ports.audio_input(ChannelMap::MONO);
        let out = ports.audio_output(ChannelMap::MONO);
        let effect = self.0.take().expect("prepared once");
        Ok((ports, Box::new(OneProcessor { effect, input, out })))
    }
}

impl<E: Effect> Processor<f32> for OneProcessor<E> {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let silent = io.audio_input_is_silent(self.input);
        let mut block = io.audio_block(self.input, self.out);
        let (input, mut output) = block.split();
        self.effect.run(input.plane(0), output.plane_mut(0));
        if (silent || self.effect.hears_by_its_samples()) && self.effect.rests() {
            self.effect.clear();
            io.report_idle();
        }
    }
}

fn effect<E: Effect>(effect: E) -> Instance<f32> {
    Instance::new(One(Some(effect)))
}

/// Turns the signal upside down: a silent input gives the negative zero.
struct Inverter;

impl Effect for Inverter {
    fn run(&mut self, input: &[f32], output: &mut [f32]) {
        for (y, x) in output.iter_mut().zip(input) {
            *y = -x;
        }
    }

    fn rests(&self) -> bool {
        true
    }
}

#[test]
fn an_inverter_that_rests_passes() {
    let report = pass(check_node(EFFECT, LatencyBy::Onset, || effect(Inverter)).run());
    for check in [Check::Idle, Check::Cut, Check::FirstCall] {
        assert!(report.ran.contains(&check), "{check:?} ran: {report:?}");
    }
}

/// A delay that gives only what comes back.
struct WetDelay {
    line: Box<[f32]>,
    at: usize,
}

impl WetDelay {
    fn new(frames: usize) -> Self {
        Self {
            line: vec![0.0; frames].into(),
            at: 0,
        }
    }
}

impl Effect for WetDelay {
    fn run(&mut self, input: &[f32], output: &mut [f32]) {
        for (y, &x) in output.iter_mut().zip(input) {
            *y = self.line[self.at];
            self.line[self.at] = if x.is_finite() { x } else { 0.0 };
            self.at = (self.at + 1) % self.line.len();
        }
    }
}

#[test]
fn a_wet_delay_is_played_until_it_is_heard() {
    for milliseconds in [100, 250, 500] {
        let report = pass(
            check_node(EFFECT, BY_TIME, move || {
                effect(WetDelay::new(48 * milliseconds))
            })
            .run(),
        );
        for check in [
            Check::Outputs,
            Check::Allocation,
            Check::NonFinite,
            Check::Cut,
            Check::FirstCall,
        ] {
            assert!(
                report.ran.contains(&check),
                "{milliseconds} ms, {check:?} ran: {report:?}"
            );
        }
    }
}

/// Where the largest block is one frame, a check's own blocks hold a few frames, fewer than a
/// short delay.
#[test]
fn a_short_delay_is_heard_in_blocks_of_one_frame() {
    let block = MaxBlock::new(Samples::new(1)).expect("a block of one frame");
    let config = RenderConfig::new(SampleRate::HZ_48000, block, RenderMode::Realtime);
    let delay = || effect(WetDelay::new(72));
    pass(writes_every_output_sample(delay, EFFECT, config));
    pass(output_does_not_depend_on_the_cut(delay, EFFECT, config));
}

#[test]
fn a_node_not_heard_within_the_limit_is_told_the_limit() {
    let failure = writes_every_output_sample(
        || effect(WetDelay::new(11 * 48_000)),
        EFFECT,
        RenderConfig::default(),
    )
    .expect_err("its first sound is past the limit");
    assert!(
        matches!(failure, Failure::NothingExercised { .. }),
        "{failure}"
    );
    assert!(
        failure.to_string().contains("up to 480000 frames"),
        "{failure}"
    );
}

/// Passes its input until a sample that is no number, and is silent from then on.
struct DiesOfNan {
    dead: bool,
}

impl Effect for DiesOfNan {
    fn run(&mut self, input: &[f32], output: &mut [f32]) {
        for (y, &x) in output.iter_mut().zip(input) {
            self.dead |= !x.is_finite();
            *y = if self.dead { 0.0 } else { x };
        }
    }
}

#[test]
fn a_node_silent_for_good_after_a_nan_is_caught() {
    let failure = check_node(EFFECT, LatencyBy::Onset, || {
        effect(DiesOfNan { dead: false })
    })
    .run()
    .expect_err("it never sounds again");
    assert!(
        matches!(
            failure,
            Failure::Broke {
                check: Check::NonFinite,
                ..
            }
        ),
        "{failure}"
    );
    assert!(failure.to_string().contains("stays silent"), "{failure}");
}

/// A sine that runs from the node's first call.
struct Oscillator {
    phase: f32,
}

impl Effect for Oscillator {
    fn run(&mut self, _: &[f32], output: &mut [f32]) {
        for y in output {
            *y = self.phase.sin() * 0.25;
            self.phase = (self.phase + 0.05) % std::f32::consts::TAU;
        }
    }
}

#[test]
fn a_free_running_oscillator_is_told_to_leave_the_first_call_out() {
    let failure = first_call_equals_silence_before(
        || effect(Oscillator { phase: 0.0 }),
        EFFECT,
        RenderConfig::default(),
        tutti_units::Frame::new(48_611),
    )
    .expect_err("its phase starts at its first call");
    assert!(
        failure.to_string().contains("leave this check out"),
        "{failure}"
    );
}

/// A synthesizer of one voice: a sine under an envelope that is zero between notes, so that the
/// output there is a zero of either sign.
struct Synth;

struct SynthProcessor {
    notes: EventInput,
    out: AudioOutput,
    envelope: f32,
    phase: f32,
}

impl Node<f32> for Synth {
    fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Built {
        let mut ports = Declaration::new();
        let notes = ports.event_input();
        let out = ports.audio_output(ChannelMap::MONO);
        let processor = SynthProcessor {
            notes,
            out,
            envelope: 0.0,
            phase: 0.0,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl Processor<f32> for SynthProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let mut changes = [(0, 0.0); 16];
        let mut count = 0;
        for (range, here) in io.event_input(self.notes).segments() {
            for event in here.iter().take(changes.len() - count) {
                let is_on = event.value.words()[0] >> 20 & 0xF == 0x9;
                changes[count] = (range.start, if is_on { 1.0 } else { 0.0 });
                count += 1;
            }
        }
        let mut output = io.audio_output(self.out);
        let mut next = 0;
        for (frame, y) in output.plane_mut(0).iter_mut().enumerate() {
            while next < count && changes[next].0 <= frame {
                self.envelope = changes[next].1;
                // A note starts its own sine.
                self.phase = 0.0;
                next += 1;
            }
            *y = self.envelope * self.phase.sin() * 0.25;
            // It runs on between notes, so the zeros there take either sign.
            self.phase = (self.phase + 0.7) % std::f32::consts::TAU;
        }
    }
}

#[test]
fn a_synthesizer_with_zeros_of_either_sign_passes() {
    let report = pass(check_node(SOURCE, BY_NOTES, || Instance::new(Synth)).run());
    for check in [Check::Cut, Check::FirstCall] {
        assert!(report.ran.contains(&check), "{check:?} ran: {report:?}");
    }
}

/// Passes its notes on, with a fault of choice.
#[derive(Clone, Copy, PartialEq)]
enum Passes {
    /// All of them, and ends what it holds when a wire or the node goes.
    All,
    /// Every Note Off is lost on the way, and nothing is ended.
    NoteOffsLost,
    /// Every Note Off is lost on the way, though the node's own record sees it.
    NoteOffsLostButRemembered,
}

struct Passer(Passes);

struct PasserProcessor {
    passes: Passes,
    notes: EventInput,
    out: EventOutput,
    held: [bool; 128],
}

impl Node<f32> for Passer {
    fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Built {
        let rate = FixedRate::new(256).expect("a rate");
        let mut ports = Declaration::new();
        let notes = ports.event_input();
        let out = ports.event_output(rate);
        if self.0 != Passes::NoteOffsLost {
            ports.set_final_call(rate);
        }
        let processor = PasserProcessor {
            passes: self.0,
            notes,
            out,
            held: [false; 128],
        };
        Ok((ports, Box::new(processor)))
    }
}

impl PasserProcessor {
    fn end_held(&self, mut push: impl FnMut(Ump)) {
        for (number, _) in (0u32..).zip(self.held).filter(|&(_, held)| held) {
            push(Ump::masked([0x4080_0000 | number << 8, 0x8000_0000, 0, 0]));
        }
    }
}

impl Processor<f32> for PasserProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let mut given = [None; 16];
        for (slot, event) in given.iter_mut().zip(io.event_input(self.notes).iter()) {
            *slot = Some((event.offset, *event.value));
        }
        let mut out = io.event_output(self.out);
        for (offset, packet) in given.into_iter().flatten() {
            let word = packet.words()[0];
            let is_on = word >> 20 & 0xF == 0x9;
            self.held[(word >> 8 & 0x7F) as usize] = is_on;
            if is_on || self.passes == Passes::All {
                let _ = out.push_at(offset, packet);
            }
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, f32>) {
        let mut out = io.event_output(self.out);
        self.end_held(|off| {
            let _ = out.push_at(Samples::ZERO, off);
        });
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        self.end_held(|off| {
            let _ = events.push_at(Samples::ZERO, off);
        });
    }
}

#[test]
fn a_passer_that_hangs_notes_is_caught_without_being_told_of_removal() {
    let check = |passes| check_node(SOURCE, BY_NOTES, move || Instance::new(Passer(passes))).run();
    let report = pass(check(Passes::All));
    assert!(report.ran.contains(&Check::Release), "{report:?}");
    assert!(
        report.with_crate_events.contains(&Check::Release),
        "{report:?}"
    );
    for passes in [Passes::NoteOffsLost, Passes::NoteOffsLostButRemembered] {
        let failure = check(passes).expect_err("a note is left sounding");
        assert!(
            matches!(
                failure,
                Failure::Broke {
                    check: Check::Release,
                    ..
                }
            ),
            "{failure}"
        );
        let text = failure.to_string();
        for named in ["Processor::release", "Processor::end", "set_final_call"] {
            assert!(text.contains(named), "{named}: {text}");
        }
    }
}

#[test]
fn a_list_of_changes_that_is_empty_proves_nothing_of_waking() {
    let failure = check_node(EFFECT, LatencyBy::Onset, || effect(Inverter))
        .changes(0.0, || (effect(Inverter), Vec::<Change>::new()))
        .run()
        .expect_err("no change to wake for");
    assert!(
        matches!(
            failure,
            Failure::NothingExercised {
                check: Check::Wakes,
                ..
            }
        ),
        "{failure}"
    );
}

#[test]
fn a_report_says_no_more_than_was_run() {
    let report = pass(check_node(EFFECT, BY_TIME, || effect(Inverter)).run());
    for check in &report.with_crate_events {
        assert!(report.ran.contains(check), "{check:?}: {report:?}");
    }
    assert!(
        report
            .left_out
            .contains(&(Check::Latency, "its delay is its sound, not a latency")),
        "{report:?}"
    );
}

#[test]
fn leaving_every_check_out_is_an_error() {
    let mut check = check_node(EFFECT, LatencyBy::Onset, || effect(Inverter));
    for each in [
        Check::Outputs,
        Check::Allocation,
        Check::Idle,
        Check::Wakes,
        Check::NonFinite,
        Check::Latency,
        Check::Cut,
        Check::FirstCall,
        Check::SilentControl,
        Check::F32AndF64,
        Check::Release,
        Check::EventRate,
    ] {
        check = check.leave_out(each, "nothing is left");
    }
    assert_eq!(check.run(), Err(Failure::NothingRan));
}

#[test]
fn a_shape_that_does_not_fit_is_said_to_be_the_test_s_mistake() {
    let failure = check_node(SOURCE, LatencyBy::Onset, || effect(Inverter))
        .run()
        .expect_err("the node has an audio input");
    assert!(matches!(failure, Failure::Setup { .. }), "{failure}");
    assert!(!failure.to_string().contains("Usually"), "{failure}");
    assert_eq!(format!("{failure:?}"), failure.to_string());
}

#[test]
fn a_panic_in_process_is_reported_as_a_panic() {
    struct Panics;
    impl Effect for Panics {
        fn run(&mut self, _: &[f32], _: &mut [f32]) {
            panic!("an index past the end");
        }
    }
    let failure = check_node(EFFECT, LatencyBy::Onset, || effect(Panics))
        .run()
        .expect_err("it panics");
    assert!(matches!(failure, Failure::Panicked { .. }), "{failure}");
    assert!(
        failure.to_string().contains("an index past the end"),
        "{failure}"
    );
}

/// A delay of 65 frames with a second tap 62 frames on, so that it rings until 127 frames after
/// its input. Its tail leaves the latency out: it reports idle once it has had 65 frames of
/// silence.
struct SleepsTooEarly {
    line: [f32; 128],
    at: usize,
    quiet: usize,
}

impl Effect for SleepsTooEarly {
    fn run(&mut self, input: &[f32], output: &mut [f32]) {
        for (y, &x) in output.iter_mut().zip(input) {
            self.line[self.at] = if x.is_finite() { x } else { 0.0 };
            *y = self.line[(self.at + 128 - 65) % 128] + self.line[(self.at + 128 - 127) % 128];
            self.at = (self.at + 1) % 128;
            self.quiet = if x == 0.0 { self.quiet + 1 } else { 0 };
        }
    }

    fn rests(&self) -> bool {
        self.quiet >= 65
    }

    fn clear(&mut self) {
        self.line = [0.0; 128];
    }
}

/// In blocks of 64 frames its report comes after 128 frames of silence, when it has played all it
/// had.
#[test]
fn a_report_that_long_blocks_hide_is_caught() {
    let early = || {
        effect(SleepsTooEarly {
            line: [0.0; 128],
            at: 0,
            quiet: 0,
        })
    };
    let failure = idle_is_honest(
        early,
        EFFECT,
        RenderConfig::default(),
        &sound_between_silences(64, 320),
    )
    .expect_err("it sleeps with sound left to play");
    assert!(
        matches!(
            failure,
            Failure::Broke {
                check: Check::Idle,
                ..
            }
        ),
        "{failure}"
    );
    assert!(
        failure.to_string().contains("in blocks of 1 frame,"),
        "{failure}"
    );
}

/// Gives its input, beside half a second of it later, and allocates each time its line comes
/// round.
struct Echo {
    line: Box<[f32]>,
    at: usize,
}

impl Effect for Echo {
    fn run(&mut self, input: &[f32], output: &mut [f32]) {
        for (y, &x) in output.iter_mut().zip(input) {
            *y = x + self.line[self.at];
            self.line[self.at] = if x.is_finite() { x * 0.5 } else { 0.0 };
            self.at += 1;
            if self.at == self.line.len() {
                self.at = 0;
                std::hint::black_box(vec![0_u8; 64]);
            }
        }
    }
}

#[test]
fn a_delayed_part_beside_a_dry_path_is_played_when_its_length_is_given() {
    let echo = || {
        effect(Echo {
            line: vec![0.0; 24_000].into(),
            at: 0,
        })
    };
    let config = RenderConfig::default();
    // Heard at once, so its line never comes round.
    pass(process_does_not_allocate(echo, EFFECT, config));
    let failure = process_does_not_allocate(
        move || echo().with_longest_delay(Samples::new(24_000)),
        EFFECT,
        config,
    )
    .expect_err("its line comes round");
    assert!(
        matches!(
            failure,
            Failure::Broke {
                check: Check::Allocation,
                ..
            }
        ),
        "{failure}"
    );
}

/// Passes its input until a sample that is no number, and gives one value from then on.
struct SticksAt {
    stuck: bool,
    value: f32,
}

impl Effect for SticksAt {
    fn run(&mut self, input: &[f32], output: &mut [f32]) {
        for (y, &x) in output.iter_mut().zip(input) {
            self.stuck |= !x.is_finite();
            *y = if self.stuck { self.value } else { x };
        }
    }
}

#[test]
fn a_node_stuck_at_a_value_after_a_nan_is_caught() {
    for value in [1.0, 1e-30] {
        let failure = non_finite_input_does_not_latch(
            || {
                effect(SticksAt {
                    stuck: false,
                    value,
                })
            },
            EFFECT,
            RenderConfig::default(),
        )
        .expect_err("it does not follow its input");
        assert!(
            failure.to_string().contains("another level"),
            "{value}: {failure}"
        );
    }
}

/// Passes its notes on 2,000 frames late, and ends those it has sent when told to, or never.
struct LateNotes {
    ends_them: bool,
}

struct LateNotesProcessor {
    ends_them: bool,
    notes: EventInput,
    out: EventOutput,
    waiting: [Option<(u64, Ump)>; 32],
    sounding: [bool; 128],
}

impl Node<f32> for LateNotes {
    fn prepare(&mut self, _: &mut PrepareContext<'_>) -> Built {
        let rate = FixedRate::new(256).expect("a rate");
        let mut ports = Declaration::new();
        let notes = ports.event_input();
        let out = ports.event_output(rate);
        if self.ends_them {
            ports.set_final_call(rate);
        }
        let processor = LateNotesProcessor {
            ends_them: self.ends_them,
            notes,
            out,
            waiting: [None; 32],
            sounding: [false; 128],
        };
        Ok((ports, Box::new(processor)))
    }
}

impl LateNotesProcessor {
    fn end_sounding(&self, mut push: impl FnMut(Ump)) {
        for (number, _) in (0u32..).zip(self.sounding).filter(|&(_, on)| on) {
            push(Ump::masked([0x4080_0000 | number << 8, 0x8000_0000, 0, 0]));
        }
    }
}

impl Processor<f32> for LateNotesProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let start = io.output_frame().get();
        let end = start + io.block_frames().get() as u64;
        for event in io.event_input(self.notes).iter() {
            if let Some(free) = self.waiting.iter_mut().find(|slot| slot.is_none()) {
                *free = Some((start + event.offset.get() as u64 + 2_000, *event.value));
            }
        }
        let mut out = io.event_output(self.out);
        for slot in &mut self.waiting {
            if let Some((at, packet)) = *slot
                && at < end
            {
                let word = packet.words()[0];
                self.sounding[(word >> 8 & 0x7F) as usize] = word >> 20 & 0xF == 0x9;
                let _ = out.push_at(Samples::new(at.saturating_sub(start) as usize), packet);
                *slot = None;
            }
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, f32>) {
        let mut out = io.event_output(self.out);
        if self.ends_them {
            self.end_sounding(|off| {
                let _ = out.push_at(Samples::ZERO, off);
            });
        }
    }

    fn release(&mut self, _: EventOutput, events: &mut EventWriter<'_>) {
        self.end_sounding(|off| {
            let _ = events.push_at(Samples::ZERO, off);
        });
    }
}

#[test]
fn a_removal_waits_for_a_note_that_comes_late() {
    let check = |ends_them| {
        check_node(SOURCE, BY_NOTES, move || {
            Instance::new(LateNotes { ends_them })
        })
        .leave_out(Check::Cut, "its notes wait by the block")
        .leave_out(Check::Idle, "it reports none")
        .run()
    };
    let report = pass(check(true));
    assert!(report.ran.contains(&Check::Release), "{report:?}");
    let failure = check(false).expect_err("its notes are never ended when it goes");
    assert!(
        matches!(
            failure,
            Failure::Broke {
                check: Check::Release,
                ..
            }
        ),
        "{failure}"
    );
}

/// A delay of 300 frames that reports idle once it has read 100 frames of zeros, whether or not
/// they are marked.
struct ReadsItsSamples {
    line: [f32; 300],
    at: usize,
    quiet: usize,
}

impl Effect for ReadsItsSamples {
    fn run(&mut self, input: &[f32], output: &mut [f32]) {
        for (y, &x) in output.iter_mut().zip(input) {
            *y = self.line[self.at];
            self.line[self.at] = if x.is_finite() { x } else { 0.0 };
            self.at = (self.at + 1) % 300;
            self.quiet = if x == 0.0 { self.quiet + 1 } else { 0 };
        }
    }

    fn rests(&self) -> bool {
        self.quiet >= 100
    }

    fn clear(&mut self) {
        self.line = [0.0; 300];
    }

    fn hears_by_its_samples(&self) -> bool {
        true
    }
}

#[test]
fn a_node_that_reads_silence_from_its_samples_is_not_told_by_them_either() {
    let failure = idle_is_honest(
        || {
            effect(ReadsItsSamples {
                line: [0.0; 300],
                at: 0,
                quiet: 0,
            })
        },
        EFFECT,
        RenderConfig::default(),
        &sound_between_silences(64, 20),
    )
    .expect_err("it sleeps with sound left to play");
    assert!(
        failure.to_string().contains("sound left to play"),
        "{failure}"
    );
}

/// A delay of 200 frames that reports idle after one silent block of 32 frames or more, so never in
/// short blocks.
struct GivesUpAfterALongBlock {
    line: [f32; 200],
    at: usize,
    silent_block: bool,
}

impl Effect for GivesUpAfterALongBlock {
    fn run(&mut self, input: &[f32], output: &mut [f32]) {
        for (y, &x) in output.iter_mut().zip(input) {
            *y = self.line[self.at];
            self.line[self.at] = if x.is_finite() { x } else { 0.0 };
            self.at = (self.at + 1) % 200;
        }
        self.silent_block = input.len() >= 32 && input.iter().all(|&x| x == 0.0);
    }

    fn rests(&self) -> bool {
        self.silent_block
    }

    fn clear(&mut self) {
        self.line = [0.0; 200];
    }
}

/// No short block shows this one, so the script as the caller cut it has to.
#[test]
fn a_tail_given_up_in_long_blocks_alone_is_caught() {
    let failure = idle_is_honest(
        || {
            effect(GivesUpAfterALongBlock {
                line: [0.0; 200],
                at: 0,
                silent_block: false,
            })
        },
        EFFECT,
        RenderConfig::default(),
        &sound_between_silences(64, 20),
    )
    .expect_err("it sleeps with sound left to play");
    assert!(
        failure.to_string().contains("sound left to play"),
        "{failure}"
    );
}

/// Its input 100 frames later. It reports idle once it has had 100 frames of silence, and empties
/// its line. What sound leaves behind decides how soon it does so again.
struct ForgetsToStartOver {
    line: [f32; 100],
    at: usize,
    quiet: usize,
    has_rested: bool,
    /// Whether sound sets the count of silence back to 0, and one quiet sample will do after a
    /// rest: the other of the two faults.
    is_hasty_after_a_rest: bool,
}

impl Effect for ForgetsToStartOver {
    fn run(&mut self, input: &[f32], output: &mut [f32]) {
        for (y, &x) in output.iter_mut().zip(input) {
            *y = self.line[self.at];
            self.line[self.at] = if x.is_finite() { x } else { 0.0 };
            self.at = (self.at + 1) % 100;
            if x == 0.0 {
                self.quiet += 1;
            } else if self.is_hasty_after_a_rest {
                self.quiet = 0;
            }
        }
    }

    fn rests(&self) -> bool {
        if self.is_hasty_after_a_rest && self.has_rested {
            self.quiet > 0
        } else {
            self.quiet >= 100
        }
    }

    fn clear(&mut self) {
        self.line = [0.0; 100];
        self.has_rested = true;
    }
}

#[test]
fn a_node_that_rests_too_soon_the_second_time_is_caught() {
    for is_hasty_after_a_rest in [false, true] {
        let failure = idle_is_honest(
            || {
                effect(ForgetsToStartOver {
                    line: [0.0; 100],
                    at: 0,
                    quiet: 0,
                    has_rested: false,
                    is_hasty_after_a_rest,
                })
            },
            EFFECT,
            RenderConfig::default(),
            &sound_between_silences(64, 20),
        )
        .expect_err("its second rest cuts off its sound");
        assert!(
            failure.to_string().contains("sound left to play"),
            "{is_hasty_after_a_rest}: {failure}"
        );
    }
}

/// Its input, beside it a second later, coming round again at half the level. It reports idle once
/// it has had one second of silence.
struct EchoThatRestsAfterOneRepeat {
    line: Box<[f32]>,
    at: usize,
    quiet: usize,
}

impl Effect for EchoThatRestsAfterOneRepeat {
    fn run(&mut self, input: &[f32], output: &mut [f32]) {
        for (y, &x) in output.iter_mut().zip(input) {
            let back = self.line[self.at];
            *y = x + back;
            self.line[self.at] = if x.is_finite() { x + back * 0.5 } else { 0.0 };
            self.at = (self.at + 1) % self.line.len();
            self.quiet = if x == 0.0 { self.quiet + 1 } else { 0 };
        }
    }

    fn rests(&self) -> bool {
        self.quiet >= self.line.len()
    }

    fn clear(&mut self) {
        self.line.fill(0.0);
    }
}

#[test]
fn the_length_of_a_delay_lengthens_the_silences_of_the_idle_check() {
    let echo = || {
        effect(EchoThatRestsAfterOneRepeat {
            line: vec![0.0; 48_000].into(),
            at: 0,
            quiet: 0,
        })
    };
    let script = sound_between_silences(64, 320);
    let config = RenderConfig::default();
    let summary = pass(idle_is_honest(echo, EFFECT, config, &script));
    assert_eq!(
        summary.skipped, 0,
        "its silences are too short for it to rest"
    );
    let failure = idle_is_honest(
        move || echo().with_longest_delay(Samples::new(48_000)),
        EFFECT,
        config,
        &script,
    )
    .expect_err("its second repeat is cut off");
    assert!(
        failure.to_string().contains("sound left to play"),
        "{failure}"
    );
}
