//! What `check_node` runs and reports, the notes it gives a node that is given no events, the
//! allocation rule and the rule of a removed node.

use crate::gate::{self, Fault as GateFault, SHAPE as GATE, note_off, note_on, timed};
use crate::pass;
use crate::probe::{Fault, SHAPE, instance};
use tutti_graph_contract::{
    Change, Check, Failure, Instance, LatencyBy, Release, Shape, check_node, f32_agrees_with_f64,
    idle_is_honest, non_finite_input_does_not_latch, output_does_not_depend_on_the_cut,
    process_does_not_allocate, removal_ends_what_it_started, silent_control_equals_knob,
    sound_between_silences, writes_every_output_sample,
};
use tutti_graph_node::{
    Declaration, EventInput, EventOutput, FixedRate, Io, Node, PrepareContext, PrepareError,
    Processor, RenderConfig,
};
use tutti_ump::midi1::system::{Message as System, RealTime};
use tutti_ump::{Group, Message, Ump};
use tutti_units::Samples;

fn quiet_gate(fault: GateFault) -> Instance<f32> {
    gate::gate(fault, []).0
}

const NO_LATENCY: LatencyBy = LatencyBy::NotRead("its output depends on its notes");

#[test]
fn an_honest_node_with_an_event_input_passes_on_the_crates_notes() {
    let report = pass(check_node(GATE, NO_LATENCY, || quiet_gate(GateFault::None)).run());
    for check in [Check::Outputs, Check::Cut, Check::FirstCall, Check::Idle] {
        assert!(report.ran.contains(&check), "{check:?} ran: {report:?}");
        assert!(
            report.with_crate_events.contains(&check),
            "{check:?} is said to have the crate's notes: {report:?}"
        );
    }
    assert_eq!(report.not_given, [Check::Wakes, Check::F32AndF64]);
    assert_eq!(
        report.left_out,
        [(Check::Latency, "its output depends on its notes")]
    );
}

#[test]
fn a_failure_names_the_check_and_lists_the_events_near_it() {
    let failure = check_node(GATE, NO_LATENCY, || quiet_gate(GateFault::IgnoresTheFrame))
        .run()
        .expect_err("the gate acts at the start of the block");
    assert!(
        matches!(
            failure,
            Failure::Broke {
                check: Check::Cut,
                ..
            }
        ),
        "{failure:?}"
    );
    let text = failure.to_string();
    assert!(text.starts_with("the node breaks a rule: "), "{text}");
    assert!(text.contains("the crate's own"), "whose events: {text}");
    assert!(
        text.contains("event input 0, frame "),
        "where they were: {text}"
    );
}

#[test]
fn a_report_lists_what_was_left_out_and_runs_the_rest() {
    let report = pass(
        check_node(SHAPE, LatencyBy::Onset, || instance(Fault::None))
            .leave_out(Check::FirstCall, "it is not the subject")
            .run(),
    );
    assert_eq!(
        report.left_out,
        [(Check::FirstCall, "it is not the subject")]
    );
    assert!(report.ran.contains(&Check::Latency));
    assert!(!report.ran.contains(&Check::FirstCall));
    assert!(report.with_crate_events.is_empty(), "{report:?}");
}

#[test]
fn changes_add_the_check_of_waking() {
    let check = |fault| {
        check_node(SHAPE, LatencyBy::Onset, move || scaled32(fault).0)
            .changes(0.0, move || {
                let (node, write) = scaled32(fault);
                (node, vec![Change::new("gain", write)])
            })
            .leave_out(Check::Idle, "the reports are not the subject")
            .run()
    };
    assert!(
        pass(check(Fault::ScalesByACellAndWakes))
            .ran
            .contains(&Check::Wakes)
    );
    let failure = check(Fault::ScalesByACellAndSkips).expect_err("it sleeps through the write");
    assert!(
        matches!(
            failure,
            Failure::Broke {
                check: Check::Wakes,
                ..
            }
        ),
        "{failure:?}"
    );
}

fn scaled32(fault: Fault) -> (Instance<f32>, impl FnOnce() + 'static) {
    let (node, cell) = crate::probe::instance_with_cell::<f32>(fault);
    cell.store(1.0f64.to_bits(), std::sync::atomic::Ordering::Relaxed);
    (node, move || {
        cell.store(0.25f64.to_bits(), std::sync::atomic::Ordering::Relaxed);
    })
}

/// Passes its events on, or sends a clock, with one fault of choice.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Sends {
    /// Its input, with a Note Off for each held note when a wire or the node goes.
    Notes,
    /// As `Notes`, and a removed wire is told nothing.
    NotesLeftOnAWire,
    /// A timing clock in each block, and Stop when a wire or the node goes.
    Clock,
    /// As `Clock`, and no final call.
    ClockLeftRunning,
}

struct Sender(Sends);

struct SenderProcessor {
    sends: Sends,
    input: EventInput,
    out: EventOutput,
    held: [bool; 128],
}

impl Node<f32> for Sender {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let rate = FixedRate::new(256).expect("a rate");
        let mut ports = Declaration::new();
        let input = ports.event_input();
        let out = ports.event_output(rate);
        if self.0 != Sends::ClockLeftRunning {
            ports.set_final_call(rate);
        }
        let processor = SenderProcessor {
            sends: self.0,
            input,
            out,
            held: [false; 128],
        };
        Ok((ports, Box::new(processor)))
    }
}

fn real_time(message: RealTime) -> Ump {
    Message::System(Group::MIN, System::RealTime(message)).into()
}

impl SenderProcessor {
    fn note_offs(&self, mut push: impl FnMut(Ump)) {
        for (number, _) in (0u32..).zip(self.held).filter(|&(_, held)| held) {
            push(Ump::masked([0x4080_0000 | number << 8, 0x8000_0000, 0, 0]));
        }
    }
}

impl Processor<f32> for SenderProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        if matches!(self.sends, Sends::Clock | Sends::ClockLeftRunning) {
            let mut out = io.event_output(self.out);
            let _ = out.push_at(Samples::ZERO, real_time(RealTime::TimingClock));
            return;
        }
        let mut given = [None; 16];
        for (slot, event) in given.iter_mut().zip(io.event_input(self.input).iter()) {
            *slot = Some((event.offset, *event.value));
        }
        let mut out = io.event_output(self.out);
        for (offset, packet) in given.into_iter().flatten() {
            let word = packet.words()[0];
            let number = (word >> 8 & 0x7F) as usize;
            self.held[number] = word >> 20 & 0xF == 0x9;
            let _ = out.push_at(offset, packet);
        }
    }

    fn end(&mut self, io: &mut Io<'_, '_, f32>) {
        let mut out = io.event_output(self.out);
        if self.sends == Sends::Clock {
            let _ = out.push_at(Samples::ZERO, real_time(RealTime::Stop));
        } else {
            self.note_offs(|off| {
                let _ = out.push_at(Samples::ZERO, off);
            });
        }
    }

    fn release(&mut self, _: EventOutput, events: &mut tutti_graph_node::EventWriter<'_>) {
        match self.sends {
            Sends::Clock => {
                let _ = events.push_at(Samples::ZERO, real_time(RealTime::Stop));
            }
            Sends::Notes => self.note_offs(|off| {
                let _ = events.push_at(Samples::ZERO, off);
            }),
            Sends::NotesLeftOnAWire | Sends::ClockLeftRunning => {}
        }
    }
}

fn sender(sends: Sends) -> impl Fn() -> Box<dyn Node<f32>> {
    move || Box::new(Sender(sends))
}

fn a_note_held() -> Release {
    Release::NotesOff {
        input: vec![(10, note_on())],
    }
}

#[test]
fn notes_that_are_ended_pass() {
    let released = pass(removal_ends_what_it_started(
        sender(Sends::Notes),
        &a_note_held(),
        2,
    ));
    assert_eq!((released.over_the_wire, released.at_the_end), (1, 1));
}

#[test]
fn a_note_left_on_a_removed_wire_is_caught() {
    let failure = removal_ends_what_it_started(sender(Sends::NotesLeftOnAWire), &a_note_held(), 2)
        .expect_err("the wire keeps its note");
    assert!(
        matches!(
            failure,
            Failure::Broke {
                check: Check::Release,
                ..
            }
        ),
        "{failure:?}"
    );
}

#[test]
fn a_removal_with_no_note_sounding_exercises_nothing() {
    let release = Release::NotesOff {
        input: vec![(10, note_on()), (20, note_off())],
    };
    let failure = removal_ends_what_it_started(sender(Sends::Notes), &release, 2)
        .expect_err("no note sounds");
    assert!(
        matches!(
            failure,
            Failure::NothingExercised {
                check: Check::Release,
                ..
            }
        ),
        "{failure:?}"
    );
}

#[test]
fn a_clock_that_stops_its_receivers_passes_and_one_left_running_is_caught() {
    let stop = Release::Last(real_time(RealTime::Stop));
    pass(removal_ends_what_it_started(sender(Sends::Clock), &stop, 2));
    let failure = removal_ends_what_it_started(sender(Sends::ClockLeftRunning), &stop, 2)
        .expect_err("no final call");
    assert!(
        matches!(
            failure,
            Failure::Broke {
                check: Check::Release,
                ..
            }
        ),
        "{failure:?}"
    );
}

#[test]
fn a_node_said_to_have_nothing_to_end_asks_for_no_final_call() {
    let nothing = Release::Nothing("it is said to send no note");
    pass(removal_ends_what_it_started(
        sender(Sends::ClockLeftRunning),
        &nothing,
        2,
    ));
    removal_ends_what_it_started(sender(Sends::Clock), &nothing, 2)
        .expect_err("it asks for a final call");
}

#[test]
fn a_removal_is_checked_without_being_told() {
    let shape = Shape {
        signals: 0,
        controls: 0,
    };
    let make = || Instance::new(Sender(Sends::Notes));
    let report = pass(check_node(shape, NO_LATENCY, make).run());
    assert!(report.ran.contains(&Check::Release), "{report:?}");
    assert!(report.ran.contains(&Check::EventRate), "{report:?}");
    // A node that sends no note has no removal to check until it is told what to look for.
    let clock = || Instance::new(Sender(Sends::Clock));
    let report = pass(
        check_node(shape, NO_LATENCY, clock)
            .leave_out(Check::Cut, "it ticks once in each block")
            .leave_out(Check::EventRate, "it ticks once in each block")
            .run(),
    );
    assert!(report.not_given.contains(&Check::Release), "{report:?}");
    let report = pass(
        check_node(shape, NO_LATENCY, make)
            .releases(a_note_held())
            .run(),
    );
    assert!(report.ran.contains(&Check::Release), "{report:?}");
}

/// A pass-through that builds a list in each call.
struct Allocates;

struct AllocatesProcessor(tutti_graph_node::AudioInput, tutti_graph_node::AudioOutput);

impl Node<f32> for Allocates {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.audio_input(tutti_buffers::ChannelMap::MONO);
        let out = ports.audio_output(tutti_buffers::ChannelMap::MONO);
        Ok((ports, Box::new(AllocatesProcessor(input, out))))
    }
}

impl Processor<f32> for AllocatesProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let mut block = io.audio_block(self.0, self.1);
        let (input, mut out) = block.split();
        let copy: Vec<f32> = std::hint::black_box(input.plane(0).to_vec());
        out.plane_mut(0).copy_from_slice(&copy);
    }
}

#[test]
fn a_node_that_allocates_in_process_is_caught() {
    let shape = Shape {
        signals: 1,
        controls: 0,
    };
    let failure = process_does_not_allocate(
        || Instance::<f32>::new(Allocates),
        shape,
        RenderConfig::default(),
    )
    .expect_err("it builds a Vec");
    assert!(
        matches!(
            failure,
            Failure::Broke {
                check: Check::Allocation,
                ..
            }
        ),
        "{failure:?}"
    );
    pass(process_does_not_allocate(
        || instance::<f32>(Fault::None),
        SHAPE,
        RenderConfig::default(),
    ));
}

#[test]
fn events_the_caller_gives_are_not_added_to() {
    let failure = output_does_not_depend_on_the_cut(
        || gate::gate::<f32>(GateFault::None, [timed(1 << 30, note_on())]).0,
        GATE,
        RenderConfig::default(),
    )
    .expect_err("its one event is past every check");
    assert!(
        matches!(failure, Failure::NothingExercised { .. }),
        "{failure:?}"
    );
}

/// A node whose output never leaves zero keeps every rule of output, and proves none of them.
/// That it allocates nothing is proven of it: its silent path is what runs.
#[test]
fn a_node_that_never_sounds_passes_no_check() {
    fn mute<F: tutti_graph_node::tutti_buffers::Float>() -> Instance<F> {
        let (node, cell) = crate::probe::instance_with_cell::<F>(Fault::ScalesByACellAndWakes);
        cell.store(0.0f64.to_bits(), std::sync::atomic::Ordering::Relaxed);
        node
    }
    let config = RenderConfig::default();
    let blocks = sound_between_silences(64, 320);
    let results = [
        (
            "outputs",
            writes_every_output_sample(mute::<f32>, SHAPE, config),
        ),
        (
            "non-finite",
            non_finite_input_does_not_latch(mute::<f32>, SHAPE, config),
        ),
        (
            "idle",
            idle_is_honest(mute::<f32>, SHAPE, config, &blocks).map(drop),
        ),
        (
            "silent control",
            silent_control_equals_knob(mute::<f32>, SHAPE, config),
        ),
        (
            "cut",
            output_does_not_depend_on_the_cut(mute::<f32>, SHAPE, config),
        ),
        (
            "f32 and f64",
            f32_agrees_with_f64(mute::<f32>, mute::<f64>, SHAPE, config, None, 0.0),
        ),
    ];
    pass(process_does_not_allocate(mute::<f32>, SHAPE, config));
    for (check, result) in results {
        assert!(
            matches!(result, Err(Failure::NothingExercised { .. })),
            "{check}: {result:?}"
        );
    }
}

/// A mono echo of 2000 frames that feeds half of what comes out back in: nothing comes out for
/// longer than a block, and what goes in stays for many echoes.
struct Echo {
    keeps_non_finite: bool,
}

struct EchoProcessor {
    keeps_non_finite: bool,
    input: tutti_graph_node::AudioInput,
    out: tutti_graph_node::AudioOutput,
    line: Box<[f32; 2000]>,
    at: usize,
}

impl Node<f32> for Echo {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.audio_input(tutti_buffers::ChannelMap::MONO);
        let out = ports.audio_output(tutti_buffers::ChannelMap::MONO);
        let processor = EchoProcessor {
            keeps_non_finite: self.keeps_non_finite,
            input,
            out,
            line: Box::new([0.0; 2000]),
            at: 0,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl Processor<f32> for EchoProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let mut block = io.audio_block(self.input, self.out);
        let (input, mut out) = block.split();
        for (y, &x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
            *y = self.line[self.at];
            let x = if x.is_finite() || self.keeps_non_finite {
                x
            } else {
                0.0
            };
            self.line[self.at] = x + 0.5 * *y;
            self.at = (self.at + 1) % self.line.len();
        }
    }
}

#[test]
fn what_a_delay_line_keeps_is_listened_for_after_it_comes_out() {
    let shape = Shape {
        signals: 1,
        controls: 0,
    };
    let config = RenderConfig::default();
    let echo = |keeps_non_finite| move || Instance::<f32>::new(Echo { keeps_non_finite });
    pass(non_finite_input_does_not_latch(echo(false), shape, config));
    pass(output_does_not_depend_on_the_cut(
        echo(false),
        shape,
        config,
    ));
    let failure = non_finite_input_does_not_latch(echo(true), shape, config)
        .expect_err("the echo keeps the NaN for ever");
    assert!(
        matches!(
            failure,
            Failure::Broke {
                check: Check::NonFinite,
                ..
            }
        ),
        "{failure:?}"
    );
}

#[test]
fn the_readme_shows_the_example_that_is_tested() {
    let readme = include_str!("../../README.md");
    let test = include_str!("../readme_example.rs");
    let (_, shown) = test.split_once("\n\n").expect("a heading of its own");
    assert!(readme.contains(shown));
}
