//! The checks of a node with in-place ports: a delay that keeps its audio and its events in the
//! buffers they came in passes them, and one that declares another latency than it has is caught.

use crate::packets::{first_address, midi2_ump, note_off, note_on, timed};
use crate::pass;
use tutti_buffers::{ChannelMap, Float, MaxBlock};
use tutti_events::Timed;
use tutti_graph_contract::{
    Calls, Gap, Instance, LatencyBy, Shape, event_while_skipped_is_heard,
    events_stay_within_the_declared_rate, f32_agrees_with_f64, first_call_equals_silence_before,
    idle_is_honest, latency_is_as_declared, non_finite_input_does_not_latch,
    output_does_not_depend_on_the_cut, process_does_not_allocate, render, sound_between_silences,
    writes_every_output_sample,
};
use tutti_graph_node::{
    AudioInPlace, Declaration, EventInPlace, FixedRate, Io, Node, PrepareContext, PrepareError,
    Processor, RenderConfig, RenderMode,
};
use tutti_ump::Ump;
use tutti_units::Frame;
use tutti_units::SampleRate;
use tutti_units::{Latency, Samples};

/// One signal, in place.
const SHAPE: Shape = Shape::new(1, 0);

/// The frames the delay takes.
const DELAY: usize = 5;

/// The most events that wait to come out.
const WAITING: usize = 512;

/// The audio and the events of one in-place port each, [`DELAY`] frames later, declaring
/// `declared` frames of latency.
struct InPlaceDelay {
    declared: usize,
}

struct InPlaceDelayProcessor<F> {
    audio: AudioInPlace,
    events: EventInPlace,
    line: [F; DELAY],
    at: usize,
    /// The events to come, each with the graph frame it is due at, in order.
    waiting: Vec<(u64, Ump)>,
}

impl<F: Float> Node<F> for InPlaceDelay {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let audio = ports.audio_in_place(ChannelMap::MONO);
        let events = ports.event_in_place(FixedRate::ZERO);
        let latency = Latency::new(Samples::new(self.declared)).expect("a latency");
        ports.set_latency(latency);
        let processor = InPlaceDelayProcessor {
            audio,
            events,
            line: [F::ZERO; DELAY],
            at: 0,
            waiting: Vec::with_capacity(WAITING),
        };
        Ok((ports, Box::new(processor)))
    }
}

impl<F: Float> Processor<F> for InPlaceDelayProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let start = io.output_frame().get();
        let frames = io.block_frames().get() as u64;
        let silent = io.audio_in_place_is_silent(self.audio);
        {
            let mut planes = io.audio_in_place(self.audio);
            for x in &mut planes.plane_mut(0)[..frames as usize] {
                core::mem::swap(x, &mut self.line[self.at]);
                self.at = (self.at + 1) % DELAY;
            }
        }
        let mut events = io.event_in_place(self.events);
        let waiting = &mut self.waiting;
        events.retain(|event| {
            assert!(waiting.len() < WAITING, "more events than the delay keeps");
            let due = start + (event.offset.get() + DELAY) as u64;
            waiting.push((due, event.value));
            false
        });
        let due = waiting.partition_point(|&(due, _)| due < start + frames);
        for (at, event) in waiting.drain(..due) {
            let offset = Samples::new(at.saturating_sub(start) as usize);
            events.push_at(offset, event).expect("room for the event");
        }
        if silent && self.waiting.is_empty() && self.line.iter().all(|&x| x == F::ZERO) {
            io.report_idle();
        }
    }
}

fn note() -> Ump {
    midi2_ump(first_address(), note_on(60, 0x8000))
}

/// A note of 200 frames every 400, from frame 5 to past the frames any check reads.
fn notes() -> Vec<Timed<Ump>> {
    let off = midi2_ump(first_address(), note_off(60));
    (0..60)
        .flat_map(|k| [timed(k * 400 + 5, note()), timed(k * 400 + 205, off)])
        .collect()
}

fn delay<F: Float>(declared: usize, events: Vec<Timed<Ump>>) -> Instance<F> {
    Instance::new(InPlaceDelay { declared }).with_events(0, events)
}

fn passes<F: Float>() {
    let make = || delay::<F>(DELAY, notes());
    let config = RenderConfig::default();
    pass(writes_every_output_sample(make, SHAPE, config));
    pass(non_finite_input_does_not_latch(make, SHAPE, config));
    pass(latency_is_as_declared(
        || delay::<F>(DELAY, Vec::new()),
        SHAPE,
        config,
        LatencyBy::Onset,
    ));
    pass(latency_is_as_declared(
        || delay::<F>(DELAY, Vec::new()),
        SHAPE,
        config,
        LatencyBy::Centre,
    ));
    pass(output_does_not_depend_on_the_cut(make, SHAPE, config));
    pass(first_call_equals_silence_before(
        make,
        SHAPE,
        config,
        Frame::new(1_003),
    ));
    pass(events_stay_within_the_declared_rate(make, SHAPE, config));
    pass(process_does_not_allocate(make, SHAPE, config));
}

#[test]
fn an_in_place_delay_passes_the_checks_at_f32() {
    passes::<f32>();
}

#[test]
fn an_in_place_delay_passes_the_checks_at_f64() {
    passes::<f64>();
    pass(f32_agrees_with_f64(
        || delay(DELAY, notes()),
        || delay(DELAY, notes()),
        SHAPE,
        RenderConfig::default(),
        None,
        1e-7,
    ));
}

// The delay reports in the call that gives its last sample, so a report that is right comes after
// a call that ends loud wherever the blocks are cut there.
#[test]
fn a_report_with_the_call_that_gives_the_last_sample_is_right_at_any_block() {
    for largest in [1, 8, 64] {
        let block = MaxBlock::new(Samples::new(largest)).expect("a block");
        let config = RenderConfig::new(SampleRate::HZ_48000, block, RenderMode::Realtime);
        let quiet = || delay::<f64>(DELAY, vec![timed(10, note())]);
        let script = sound_between_silences(largest, 1_280 / largest);
        let summary = pass(idle_is_honest(quiet, SHAPE, config, &script));
        assert!(summary.skipped > 0, "{summary:?}");
    }
}

// In place, the sound and the events are what a skip leaves: the node is skipped through a silence
// only if the check marks its port silent, and gives the same only if the check reads it.
#[test]
fn an_idle_in_place_delay_is_skipped_and_an_event_wakes_it() {
    let config = RenderConfig::default();
    let quiet = || delay::<f64>(DELAY, vec![timed(10, note())]);
    let script = sound_between_silences(64, 20);
    let summary = pass(idle_is_honest(quiet, SHAPE, config, &script));
    assert!(summary.skipped > 0, "{summary:?}");
    let rendered = pass(render(quiet(), SHAPE, config, &script, Calls::AsAGraph));
    assert!(rendered.skipped > 0, "no block was skipped");

    let script = Gap::new(200);
    let around = || {
        let events = [timed(3, note()), timed(script.resume_frame(), note())];
        delay::<f64>(DELAY, events.to_vec())
    };
    pass(event_while_skipped_is_heard(
        around,
        0,
        note(),
        SHAPE,
        config,
        script,
        0.0,
    ));
}

#[test]
#[should_panic(expected = "the declared latency 6")]
fn a_wrong_latency_of_sound_in_place_is_caught() {
    let make = || delay::<f64>(DELAY + 1, Vec::new());
    pass(latency_is_as_declared(
        make,
        SHAPE,
        RenderConfig::default(),
        LatencyBy::Onset,
    ));
}
