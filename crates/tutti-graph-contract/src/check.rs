//! The checks.

use crate::Counting;
use crate::failure::{self, GivenEvent, Stop};
use crate::script::{
    InputBlock, Instance, Port, Shape, Source, Wiring, default_events, fill, standard_blocks,
};
use std::f64::consts::{PI, TAU};
use std::fmt;
use tutti_buffers::Float;
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, Declaration, EventSink, EventSource, OutputFrame, PortIndex, Rate,
    RenderConfig,
};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

/// How the rig is driven for one pass over a script.
#[derive(Clone, Copy)]
pub(crate) struct Pass {
    /// Whether an input whose block is exact zeros is marked silent, as the renderer marks an
    /// unwired one.
    pub(crate) flag_silent: bool,
    /// The first block of the script from which a signal input of exact zeros is given
    /// [`UNHEARD`] in their place, unmarked.
    untold_from: usize,
    /// Whether the rig skips the node as the renderer does once it has reported idle.
    honour_idle: bool,
    /// Whether a call that allocates or frees ends the check.
    no_alloc: bool,
}

impl Pass {
    /// Every block is called and no input is marked.
    pub(crate) const UNFLAGGED: Self = Self {
        flag_silent: false,
        untold_from: usize::MAX,
        honour_idle: false,
        no_alloc: false,
    };
    /// Every block is called, an input of zeros is marked silent.
    pub(crate) const FLAGGED: Self = Self {
        flag_silent: true,
        ..Self::UNFLAGGED
    };
    /// Every block is called and the node is never told that its signal is silent, by the mark or
    /// by its samples, so that it never takes its sound to be over. A control input of zeros is
    /// still marked: it reads the knob.
    const UNTOLD: Self = Self {
        untold_from: 0,
        ..Self::FLAGGED
    };
    /// Marked inputs, and the node is skipped while it is idle.
    pub(crate) const HONOURING: Self = Self {
        honour_idle: true,
        ..Self::FLAGGED
    };
}

/// What a node never told of silence is given for it: no zero, and 400 dB down.
const UNHEARD: f64 = 1e-20;

/// Both ways of presenting an input of zeros: unmarked, and marked silent.
pub(crate) const BOTH: [Pass; 2] = [Pass::UNFLAGGED, Pass::FLAGGED];

/// How a pass presented an input of zeros, in the words of a failure.
pub(crate) fn marking(pass: Pass) -> &'static str {
    if pass.flag_silent {
        "inputs of zeros marked silent"
    } else {
        "no input marked silent"
    }
}

/// What a bad value is called.
pub(crate) fn bad_value_name(bad: f64) -> &'static str {
    if bad.is_nan() {
        "a NaN"
    } else if bad > 0.0 {
        "an infinity"
    } else {
        "a negative infinity"
    }
}

/// The rig over the node of `instance`, and the script played through it; `after` sees the rig
/// after each block, with the index of the block and its first frame. Returns what the node was
/// given and how many event outputs it has.
pub(crate) fn through_rig<F: Float>(
    mut instance: Instance<F>,
    config: RenderConfig,
    shape: Shape,
    script: &[InputBlock],
    pass: Pass,
    first_frame: u64,
    mut after: impl FnMut(usize, u64, &mut NodeRig<F>, &Wiring),
) -> Driven {
    let mut rig = NodeRig::<F>::prepare(&mut instance.node, config)
        .expect("the node prepares for the config");
    rig.honour_idle(pass.honour_idle);
    let mut wiring = Wiring::from_declaration(rig.declaration(), shape);
    require_setup!(
        instance.events.len() <= wiring.events.len(),
        "the case gives events to event input {}, and the node declares {}",
        instance.events.len().saturating_sub(1),
        wiring.events.len(),
    );
    let mut delivered = vec![0; wiring.events.len()];
    // An event input the instance gives nothing gets notes of the crate's own.
    let notes = if instance.is_without_crate_notes {
        Vec::new()
    } else {
        default_events(script, first_frame)
    };
    for port in 0..wiring.events.len() {
        if instance.events.len() <= port {
            instance.events.push(Vec::new());
        }
        if instance.events[port].is_empty() && !notes.is_empty() {
            instance.events[port].clone_from(&notes);
            failure::log_events_from_crate();
        }
    }
    let mut given_frames = vec![Vec::new(); wiring.events.len()];
    let mut has_sounded = false;
    let mut frame0 = first_frame;
    for (block, step) in script.iter().enumerate() {
        (instance.tweak)(block);
        let end = frame0 + step.frames as u64;
        let mut start = frame0;
        while start < end {
            // A tweak at a frame inside the block splits it there.
            instance.run_tweaks_due(start);
            let stop = instance.next_tweak_frame(start, end).unwrap_or(end);
            let frames = (stop - start) as usize;
            for (position, (port, is_control)) in wiring.inputs().enumerate() {
                let source = if is_control {
                    step.controls[position - shape.signals]
                } else {
                    instance.sound_of(position, step.signals[position])
                };
                let mut planes = match port {
                    Port::Apart(port) => rig.audio_input_mut(port),
                    Port::InPlace(port) => rig.audio_in_place(port),
                };
                fill(&mut planes, source, position, start, frames);
                let zeros = planes
                    .as_planes()
                    .slice(..frames)
                    .iter()
                    .all(|plane| plane.iter().all(|&x| x == F::ZERO));
                if block >= pass.untold_from && !is_control && zeros {
                    fill(
                        &mut planes,
                        Source::Constant(UNHEARD),
                        position,
                        start,
                        frames,
                    );
                } else if pass.flag_silent && zeros {
                    match port {
                        Port::Apart(port) => rig.silence_audio_input(port),
                        Port::InPlace(port) => rig.silence_audio_in_place(port),
                    }
                }
            }
            for (position, &port) in wiring.events.iter().enumerate() {
                let slots = match port {
                    Port::Apart(port) => rig.event_input_mut(port),
                    Port::InPlace(port) => rig.event_in_place(port),
                };
                slots.clear();
                let mut block_events = slots.events_mut(Samples::new(frames));
                for event in instance.events_in(position, start, stop) {
                    if block_events.push(event).is_err() {
                        broke!("block {block}: the rig has no room for the events of the call");
                    }
                    delivered[position] += 1;
                    let at = start + event.offset.get() as u64;
                    given_frames[position].push(at);
                    failure::log_event(GivenEvent {
                        port: position,
                        frame: at,
                        packet: event.value,
                    });
                }
            }
            let output = OutputFrame::new(
                Frame::new(start),
                Alignment::new(Samples::ZERO),
                Arrival::new(Samples::ZERO),
            );
            let length = Samples::new(frames);
            let (ran, calls) = flush_denormals::with_no_denormals(|| {
                let before = Counting::calls_on_this_thread();
                let ran = rig.run(length, output);
                (ran, Counting::calls_on_this_thread() - before)
            });
            ran.unwrap_or_else(|error| broke!("block {block}: the rig refused the call: {error}"));
            require!(
                !pass.no_alloc || calls == 0,
                "block {block}, at frame {start}: the call allocated, grew or freed memory {calls} times"
            );
            wiring.had_events = (0..wiring.events.len())
                .any(|port| instance.events_in(port, start, stop).next().is_some());
            if let Some(message) = rig.panic_message() {
                failure::stop(Stop::Panicked(
                    Some(start),
                    format!("block {block}: the node panicked: {message}"),
                ));
            }
            wiring.frames = frames;
            has_sounded = has_sounded
                || plane_bits(&mut rig, &wiring)
                    .iter()
                    .flatten()
                    .map(|&y| f64::from_bits(y))
                    // A NaN that came through is no sound of the node's.
                    .any(|y| y != 0.0 && y.is_finite())
                || !emitted(&mut rig, &wiring, start).is_empty();
            after(block, start, &mut rig, &wiring);
            start = stop;
        }
        frame0 = end;
    }
    Driven {
        delivered,
        given_frames,
        has_sounded,
        has_outputs: !plane_bits(&mut rig, &wiring).is_empty()
            || (!instance.quiet_events && !wiring.event_outputs.is_empty()),
        event_outputs: if instance.quiet_events {
            0
        } else {
            wiring.event_outputs.len()
        },
    }
}

/// What [`through_rig`] drove.
pub(crate) struct Driven {
    /// The events each event input was given.
    pub(crate) delivered: Vec<usize>,
    /// The graph frames of those events.
    given_frames: Vec<Vec<u64>>,
    /// The event outputs of the node, none when the instance says they are quiet.
    event_outputs: usize,
    /// Whether any call gave a sample other than zero or an event.
    pub(crate) has_sounded: bool,
    /// Whether the node has an output that could.
    pub(crate) has_outputs: bool,
}

/// The seconds of sound, beyond its latency, after which a node that has given nothing is taken
/// to give nothing. No node declares its tail, so this stands for the longest delay before a
/// first sound.
pub(crate) const SECONDS_TO_BE_HEARD: usize = 10;

/// How long a node takes to be heard.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Heard {
    /// The frames of sound a check plays ahead of its own: what the node takes to give its first
    /// sample other than zero, or event, in whole blocks. 0 for a node heard in its first block,
    /// and for one never heard. No shorter figure will do: where the largest block is one frame,
    /// what a check plays of its own is ten frames.
    pub(crate) lead: usize,
    latency: usize,
    limit: usize,
}

impl Heard {
    /// The blocks of noise of `lead`, with `control` on the control inputs.
    pub(crate) fn lead_blocks(self, block: usize, control: Source) -> Vec<InputBlock> {
        vec![InputBlock::new(block, Source::Noise(0.5), control); self.lead.div_ceil(block)]
    }
}

/// Plays sound into the node until it gives some, up to its latency and
/// [`SECONDS_TO_BE_HEARD`] more, with silent and with driven control inputs.
pub(crate) fn heard_after<F: Float>(
    make: &mut impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) -> Heard {
    let block = max_block(config);
    let latency = latency_of(make, config);
    let second = config.sample_rate().get() as usize;
    let limit = latency + SECONDS_TO_BE_HEARD * second;
    let mut lead = 0;
    for control in [Source::Silence, Source::Noise(0.25)] {
        for frames in [4_096, second, limit] {
            let script = vec![
                InputBlock::new(block, Source::Noise(0.5), control);
                frames.min(limit).div_ceil(block)
            ];
            let mut first = None;
            through_rig(
                make(),
                config,
                shape,
                &script,
                Pass::FLAGGED,
                0,
                |_, start, rig, wiring| {
                    let sounds = first.is_none()
                        && (!emitted(rig, wiring, start).is_empty()
                            || plane_bits(rig, wiring)
                                .iter()
                                .flatten()
                                .map(|&y| f64::from_bits(y))
                                .any(|y| y != 0.0 && y.is_finite()));
                    if sounds {
                        first = Some(start);
                    }
                },
            );
            if let Some(first) = first {
                let first = usize::try_from(first).unwrap_or(limit);
                if first > 0 {
                    lead = lead.max(first + block);
                }
                break;
            }
        }
    }
    // A node heard at once may still have a delayed part, which only the caller knows of.
    let lead = lead.max(make().longest_delay);
    Heard {
        lead: lead.div_ceil(block) * block,
        latency,
        limit,
    }
}

/// Ends the check as one that compared nothing when the node has outputs and gave nothing on them
/// but zeros. Sound that never came proves nothing: two silences are always alike.
pub(crate) fn assert_sounded(has_sounded: bool, has_outputs: bool, heard: Heard) {
    require_that!(
        has_sounded || !has_outputs,
        "the node gave no sample other than zero and no event, so nothing was checked. It was played sound for up to {} frames, its latency of {} and {SECONDS_TO_BE_HEARD} s more: give its case what it needs to sound, such as events (`with_events`), a signal (`with_sound`) or knobs (`with_tweak`)",
        heard.limit,
        heard.latency,
    );
}

/// Panics unless every event input was given an event: a check of a node with event inputs whose
/// events all fall outside the frames it plays compares nothing of them.
pub(crate) fn assert_events_reach(delivered: &[usize]) {
    if let Some(port) = delivered.iter().position(|&events| events == 0) {
        vacuous!("event input {port} is given no event in the frames the check plays");
    }
}

/// The bits of every plane of every output of the last block of `rig`. A block the rig skipped,
/// or an output the node marked silent, reads as zeros.
pub(crate) fn plane_bits<F: Float>(rig: &mut NodeRig<F>, wiring: &Wiring) -> Vec<Vec<u64>> {
    wiring
        .all_planes(rig)
        .iter()
        .map(|plane| {
            plane
                .iter()
                .map(|&x| Into::<f64>::into(x).to_bits())
                .collect()
        })
        .collect()
}

/// One event an event output gave: the position of the port among the event outputs, the graph
/// frame and the packet. Two are equal when all three are, the packet word for word.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Emitted {
    port: usize,
    frame: u64,
    event: Ump,
}

impl fmt::Debug for Emitted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:08x?} at frame {} of event output {}",
            self.event.words(),
            self.frame,
            self.port
        )
    }
}

/// What a node gave in one block.
struct Given {
    /// The graph frame the block, or the part of it, started at.
    start: u64,
    /// The graph frame after it.
    end: u64,
    /// Whether no signal and no control is given in the block.
    is_quiet: bool,
    /// Whether the node has reported idle, in this block or the one before it was skipped on.
    has_reported: bool,
    /// Whether the node was given an event in the block.
    had_events: bool,
    /// The bits of every output sample, the planes of the audio outputs one after the other.
    audio: Vec<u64>,
    /// The events of the event outputs, port by port, each port's in the order it gave them.
    events: Vec<Emitted>,
}

/// The events of the last block of `rig`, which started at graph frame `start`. A block the rig
/// skipped holds none.
fn emitted<F: Float>(rig: &mut NodeRig<F>, wiring: &Wiring, start: u64) -> Vec<Emitted> {
    (0..wiring.event_outputs.len())
        .flat_map(|port| {
            wiring
                .events_at(rig, port)
                .into_iter()
                .map(move |event| Emitted {
                    port,
                    frame: start + event.offset.get() as u64,
                    event: event.value,
                })
        })
        .collect()
}

/// What the last block of `rig`, which started at graph frame `start`, holds.
fn given<F: Float>(rig: &mut NodeRig<F>, wiring: &Wiring, start: u64) -> Given {
    Given {
        start,
        end: start + wiring.frames as u64,
        is_quiet: false,
        has_reported: false,
        had_events: wiring.had_events,
        audio: plane_bits(rig, wiring).concat(),
        events: emitted(rig, wiring, start),
    }
}

/// The events of `blocks` as one stream, port by port, each port's in the order it gave them.
fn event_stream(blocks: &[Given]) -> Vec<Emitted> {
    let mut stream: Vec<Emitted> = blocks.iter().flat_map(|b| b.events.clone()).collect();
    // A stable sort, so the order of a port's events is the order it gave them.
    stream.sort_by_key(|event| event.port);
    stream
}

/// Panics unless each of the `ports` event outputs is among `events`: a check of an event output
/// that gives nothing compares nothing of it.
fn assert_outputs_emit<'a>(events: impl IntoIterator<Item = &'a Emitted>, ports: usize) {
    let mut seen = vec![false; ports];
    for event in events {
        let Some(seen) = seen.get_mut(event.port) else {
            broke!(
                "event output {} gives an event, and is said to be quiet",
                event.port
            );
        };
        *seen = true;
    }
    if let Some(port) = seen.iter().position(|&seen| !seen) {
        vacuous!(
            "event output {port} gives no event in the frames the check plays; if it is meant to send none here, say so with `with_quiet_event_outputs`"
        );
    }
}

/// The output of every block of `script`, the blocks skipped and what the rig drove.
fn bits_of<F: Float>(
    instance: Instance<F>,
    config: RenderConfig,
    shape: Shape,
    script: &[InputBlock],
    pass: Pass,
) -> (Vec<Given>, usize, Driven) {
    let (mut blocks, mut skipped) = (Vec::new(), 0);
    let driven = through_rig(
        instance,
        config,
        shape,
        script,
        pass,
        0,
        |block, start, rig, wiring| {
            skipped += usize::from(rig.is_skipped());
            let mut given = given(rig, wiring, start);
            given.is_quiet = is_quiet_step(&script[block], shape);
            given.has_reported = rig.is_skipped() || rig.has_reported_idle();
            blocks.push(given);
        },
    );
    (blocks, skipped, driven)
}

/// The frames of each part of the script that looks for what a control input moves: half a
/// second, so that a loudness read over 400 ms is read and a release of a tenth is over.
const FRAMES_OF_A_PART: usize = 24_000;

/// The values a control input is held at, until two of them give different outputs. The first two
/// are not each other's mirror, so that neither a knob at the end of its range nor a law that is
/// the same on both sides hides the input. The last two are for what acts only past a high level,
/// such as a gate that opens above 0.5.
const HELD_AT: [f64; 4] = [0.25, -0.5, 1.0, -1.0];

/// Every control input moves something: held at one value and at another, the node gives output
/// that differs.
///
/// Every run drives the input, since a node may take another path for a silent one. The other
/// control inputs are silent. A case whose knobs hide an input has them set in the instance
/// `make` gives. One it cannot show is named with [`Instance::with_unread_control_input`], and is
/// then refused if it moves anything.
pub(crate) fn every_control_input_is_read<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    let unread = make().unread_controls;
    for &(control, reason) in &unread {
        require!(
            control < shape.controls,
            "the case names control input {control} as unread ({reason}), and the shape has {} control inputs",
            shape.controls,
        );
    }
    if shape.controls == 0 {
        vacuous!("the node has no control input");
    }
    let heard = heard_after(&mut make, shape, config);
    let block = USUAL_BLOCK.min(max_block(config));
    let parts = [
        (heard.lead + FRAMES_OF_A_PART, Source::Noise(0.5)),
        (FRAMES_OF_A_PART, Source::Noise(0.01)),
        (FRAMES_OF_A_PART, Source::Silence),
        (FRAMES_OF_A_PART, Source::Noise(0.5)),
    ];
    let script: Vec<InputBlock> = parts
        .iter()
        .flat_map(|&(frames, signal)| {
            vec![InputBlock::new(block, signal, Source::Silence); frames.div_ceil(block)]
        })
        .collect();
    let (mut has_sounded, mut has_outputs) = (false, false);
    for control in 0..shape.controls {
        let mut held_at = |value: f64| {
            let held: Vec<InputBlock> = script
                .iter()
                .map(|step| step.with_control(control, Source::Constant(value)))
                .collect();
            let run = stream_of(make(), config, shape, &held, Pass::FLAGGED);
            assert_outputs_emit(&run.events, run.driven.event_outputs);
            has_sounded |= run.driven.has_sounded;
            has_outputs |= run.driven.has_outputs;
            (run.planes, run.events)
        };
        let first = held_at(HELD_AT[0]);
        let moves = HELD_AT[1..].iter().any(|&value| {
            let (planes, events) = held_at(value);
            events != first.1
                || planes
                    .iter()
                    .zip(&first.0)
                    .any(|(&a, &b)| !is_same_sample(a, b))
        });
        if let Some((_, reason)) = unread.iter().find(|&&(named, _)| named == control) {
            require!(
                !moves,
                "control input {control} is said to be unread ({reason}), and it moves the output",
            );
        } else {
            require!(
                moves,
                "control input {control} moves nothing: held at {HELD_AT:?} the node gives the same. Either it is never read, or this case cannot show it: give the instance knobs with which it does, or name it and say why (`Instance::with_unread_control_input`)",
            );
        }
    }
    assert_sounded(has_sounded, has_outputs, heard);
}

/// What [`stream_of`] gives of a run: each output plane in frame order, the planes one after the
/// other; the events; and the frames of each block in which the node came to report idle.
struct Stream {
    planes: Vec<u64>,
    events: Vec<Emitted>,
    reports: Vec<(usize, usize)>,
    driven: Driven,
}

/// The samples and the events that a run of `script` gives, to compare with a run cut into other
/// blocks: each output plane in frame order, the planes one after the other.
fn stream_of<F: Float>(
    instance: Instance<F>,
    config: RenderConfig,
    shape: Shape,
    script: &[InputBlock],
    pass: Pass,
) -> Stream {
    let mut planes: Vec<Vec<u64>> = Vec::new();
    let mut blocks = Vec::new();
    let mut reports = Vec::new();
    let (mut at_frame, mut had_reported) = (0, false);
    let driven = through_rig(
        instance,
        config,
        shape,
        script,
        pass,
        0,
        |block, start, rig, wiring| {
            let frames = script[block].frames;
            let has_reported = rig.is_skipped() || rig.has_reported_idle();
            if has_reported && !had_reported {
                reports.push((at_frame, at_frame + frames));
            }
            (at_frame, had_reported) = (at_frame + frames, has_reported);
            blocks.push(Given {
                end: 0,
                is_quiet: false,
                has_reported: false,
                had_events: false,
                start,
                audio: Vec::new(),
                events: emitted(rig, wiring, start),
            });
            for (at, block) in plane_bits(rig, wiring).into_iter().enumerate() {
                if planes.len() <= at {
                    planes.push(Vec::new());
                }
                planes[at].extend(block);
            }
        },
    );
    assert_events_reach(&driven.delivered);
    Stream {
        planes: planes.concat(),
        events: event_stream(&blocks),
        reports,
        driven,
    }
}

/// Panics at the first event where `a` and `b` differ, with `what` naming the pair.
fn assert_same_events(a: &[Emitted], b: &[Emitted], what: &str) {
    let at = (0..a.len().max(b.len())).find(|&at| a.get(at) != b.get(at));
    if let Some(at) = at {
        let say = |event: Option<&Emitted>| {
            event.map_or_else(|| "no event".to_owned(), |event| format!("{event:?}"))
        };
        broke!(
            "{what}: event {at} differs: {} against {}",
            say(a.get(at)),
            say(b.get(at))
        );
    }
}

/// Whether two samples, as the bits of an `f64`, are the same value. The two zeros are: a node
/// that negates a zero, or a silent output against a computed one, sounds no different. A NaN is
/// the same as a NaN of the same bits.
pub(crate) fn is_same_sample(a: u64, b: u64) -> bool {
    a == b || f64::from_bits(a) == f64::from_bits(b)
}

/// Panics at the first block where `a` and `b` differ, in a sample or in an event, with `what`
/// naming a pair of samples and `events` the pair of streams.
fn assert_same_bits(a: &[Given], b: &[Given], what: impl Fn(f64, f64) -> String, events: &str) {
    for (block, (a_block, b_block)) in a.iter().zip(b).enumerate() {
        if let Some(at) = a_block
            .audio
            .iter()
            .zip(&b_block.audio)
            .position(|(&x, &y)| !is_same_sample(x, y))
        {
            // How far the difference goes, which says whether it is a click or lasts.
            let apart = |a: &Given, b: &Given| {
                a.audio
                    .iter()
                    .zip(&b.audio)
                    .filter(|&(&x, &y)| !is_same_sample(x, y))
                    .count()
            };
            let count: usize = a.iter().zip(b).map(|(a, b)| apart(a, b)).sum();
            let last = a
                .iter()
                .zip(b)
                .rfind(|(a, b)| apart(a, b) > 0)
                .map_or(a_block.start, |(a, _)| a.start);
            failure::stop(Stop::Broke(
                Some(a_block.start),
                format!(
                    "block {block}, at frame {}, output sample {at}: {}\n{count} samples differ in all, the last of them in the block at frame {last}",
                    a_block.start,
                    what(
                        f64::from_bits(a_block.audio[at]),
                        f64::from_bits(b_block.audio[at])
                    ),
                ),
            ));
        }
        assert_same_events(
            &a_block.events,
            &b_block.events,
            &format!("block {block}: {events}"),
        );
    }
}

pub(crate) fn max_block(config: RenderConfig) -> usize {
    config.max_block().get()
}

/// Every sample of every output is written, on every call (R79).
///
/// The rig fills every output with NaN before a call, so with finite inputs a sample the node did
/// not write is not finite. The script has blocks of every length from one frame to the largest,
/// with noise on the signals, with the control inputs silent (marked and not) and with noise on
/// them.
///
/// # Panics
///
/// When an output sample is not finite after a call, or the node panics.
pub(crate) fn writes_every_output_sample<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    let heard = heard_after(&mut make, shape, config);
    let (mut has_sounded, mut has_outputs) = (false, false);
    for control in [Source::Silence, Source::Noise(0.25)] {
        let mut script = heard.lead_blocks(max_block(config), control);
        script.extend(standard_blocks(max_block(config), control));
        for pass in BOTH {
            let driven = through_rig(
                make(),
                config,
                shape,
                &script,
                pass,
                0,
                |block, _, rig, wiring| {
                    require!(
                        wiring.has_finite_outputs(rig),
                        "block {block} ({} frames, control {control:?}, {}): an output sample was left unwritten or is not finite",
                        script[block].frames,
                        marking(pass),
                    );
                },
            );
            assert_events_reach(&driven.delivered);
            has_sounded |= driven.has_sounded;
            has_outputs |= driven.has_outputs;
        }
    }
    assert_sounded(has_sounded, has_outputs, heard);
}

/// How far apart, as a factor, two levels may be and still count as the same: 12 dB, for a node
/// whose gain or tail the bad value cleared.
const SAME_LEVEL: f64 = 4.0;

/// What a node gave of the sound that came back after a bad value: per output plane, the count,
/// sum and sum of squares of its finite samples.
#[derive(Default)]
struct Again {
    planes: Vec<(f64, f64, f64)>,
    has_events: bool,
}

impl Again {
    fn hear<F: Float>(&mut self, rig: &mut NodeRig<F>, wiring: &Wiring, start: u64) {
        self.has_events |= !emitted(rig, wiring, start).is_empty();
        let planes = plane_bits(rig, wiring);
        self.planes.resize(planes.len(), (0.0, 0.0, 0.0));
        for (sum, plane) in self.planes.iter_mut().zip(planes) {
            for y in plane.into_iter().map(f64::from_bits) {
                if y.is_finite() {
                    *sum = (sum.0 + 1.0, sum.1 + y, sum.2 + y * y);
                }
            }
        }
    }

    fn has_sound(&self) -> bool {
        self.has_events || self.planes.iter().any(|plane| plane.2 > 0.0)
    }

    /// The root mean square and the standard deviation of one plane.
    fn level((count, sum, squares): (f64, f64, f64)) -> (f64, f64) {
        if count == 0.0 {
            return (0.0, 0.0);
        }
        let (mean, square) = (sum / count, squares / count);
        (square.sqrt(), (square - mean * mean).max(0.0).sqrt())
    }

    /// The first plane whose level, or whose movement, is not that of `want`: both pairs. A node
    /// stuck at a value moves less than one that follows its input.
    fn another_level(&self, want: &Self) -> Option<((f64, f64), (f64, f64))> {
        self.planes
            .iter()
            .zip(&want.planes)
            .map(|(&got, &want)| (Self::level(got), Self::level(want)))
            .find(|&(got, want)| {
                // Below -120 dB there is nothing to compare.
                want.0 > 1e-6
                    && (got.0 > want.0 * SAME_LEVEL
                        || got.0 < want.0 / SAME_LEVEL
                        || got.1 < want.1 / SAME_LEVEL)
            })
    }
}

/// The frames the check of non-finite input plays for each bad block, a second at 48 kHz, and
/// those at its end that must be finite.
const NON_FINITE_FRAMES: usize = 48_000;
const NON_FINITE_END: usize = 4_800;

/// A NaN or an infinity in the input is passed on and nothing of it is kept (R43).
///
/// A block of NaN, then one of infinity, is fed to every signal input; then the same to every
/// control input; each is followed by silence on the signals and silence on the controls. Every
/// output block that starts at least the node's latency and one block after the bad block must be
/// finite for two blocks more. The silence then goes on to a second in all, and the last tenth of
/// a second must be finite too: what a delay line or a feedback loop kept has come out by then. A
/// delay shorter than that may pass a bad sample on once. Sound then comes back, and the node
/// must give some if it gives some where zeros stood in place of the bad value.
///
/// # Panics
///
/// When such a block holds a sample that is not finite, or the node panics.
pub(crate) fn non_finite_input_does_not_latch<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    let block = max_block(config).min(64);
    let heard = heard_after(&mut make, shape, config);
    let longest_delay = make().longest_delay;
    let lead = 1 + heard.lead.div_ceil(block);
    // The tail once more: what comes late is waited for again.
    let again = (heard.lead + 4_096).div_ceil(block);
    let (mut has_sounded, mut has_outputs) = (false, false);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for on_controls in [false, true] {
            if on_controls && shape.controls == 0 || !on_controls && shape.signals == 0 {
                continue;
            }
            let noise = InputBlock::new(block, Source::Noise(0.5), Source::Silence);
            let silence = InputBlock::new(block, Source::Silence, Source::Silence);
            // The block that carries the bad value, and in the reference run zeros that count as
            // the same stretch of sound, so that the two runs are given the same events.
            let with = |value: f64| {
                if on_controls {
                    InputBlock::new(block, Source::Noise(0.5), Source::Constant(value))
                } else {
                    InputBlock::new(block, Source::Constant(value), Source::Silence)
                }
            };
            let quiet = if on_controls { noise } else { silence };
            let latency = latency_of(&mut make, config);
            let script = |value: f64| {
                let mut script = vec![noise; lead];
                script.push(with(value));
                let clear_from = script.len();
                script.extend(std::iter::repeat_n(quiet, latency.div_ceil(block) + 4));
                let soon = script.len();
                let in_all =
                    soon.max(NON_FINITE_FRAMES.max(2 * heard.lead + NON_FINITE_END) / block);
                let late = in_all - NON_FINITE_END.div_ceil(block).min(in_all - soon);
                script.resize(in_all, quiet);
                // A delay the case names gives a value back after all of it, so then every block
                // from a second after the value on is read.
                let late = if longest_delay > 0 {
                    late.min(soon.max(clear_from + NON_FINITE_FRAMES.div_ceil(block)))
                } else {
                    late
                };
                script.extend(std::iter::repeat_n(noise, again));
                (script, clear_from, soon, late, in_all)
            };
            for pass in BOTH {
                let (blocks, clear_from, soon, late, sound_again) = script(bad);
                let mut again_of_bad = Again::default();
                let driven = through_rig(
                    make(),
                    config,
                    shape,
                    &blocks,
                    pass,
                    0,
                    |index, frame0, rig, wiring| {
                        let first_clear =
                            (clear_from * block) as u64 + latency as u64 + block as u64;
                        if frame0 >= first_clear && (index < soon || index >= late) {
                            require!(
                                wiring.has_finite_outputs(rig),
                                "block {index}: {} on the {} inputs is still in the output, {} frames after it",
                                bad_value_name(bad),
                                if on_controls { "control" } else { "signal" },
                                frame0 - (clear_from * block) as u64,
                            );
                        }
                        if index >= sound_again {
                            again_of_bad.hear(rig, wiring, frame0);
                        }
                    },
                );
                has_sounded |= driven.has_sounded;
                has_outputs |= driven.has_outputs;
                // The same sound with zeros where the bad value was: what comes back is held to
                // what comes of that, so a node that plays one sound once is not asked for more.
                let (blocks, .., sound_again) = script(0.0);
                let mut again_of_zeros = Again::default();
                through_rig(
                    make(),
                    config,
                    shape,
                    &blocks,
                    pass,
                    0,
                    |index, frame0, rig, wiring| {
                        if index >= sound_again {
                            again_of_zeros.hear(rig, wiring, frame0);
                        }
                    },
                );
                let on = if on_controls { "control" } else { "signal" };
                require!(
                    again_of_bad.has_sound() || !again_of_zeros.has_sound(),
                    "after {} on the {on} inputs the node stays silent: given sound again for {} frames it gives nothing, where it sounds when given zeros in place of the bad value",
                    bad_value_name(bad),
                    again * block,
                );
                if let Some((got, want)) = again_of_bad.another_level(&again_of_zeros) {
                    broke!(
                        "after {} on the {on} inputs the node comes back at another level: given sound again it gives a level of {:e} moving by {:e}, where given zeros in place of the bad value it gives {:e} moving by {:e}",
                        bad_value_name(bad),
                        got.0,
                        got.1,
                        want.0,
                        want.1,
                    );
                }
            }
        }
    }
    assert_sounded(has_sounded, has_outputs, heard);
}

/// The ports and latency the node of `instance` declares for `config`, for a case that states
/// them as figures.
///
/// # Panics
///
/// When the node does not prepare.
#[must_use]
pub(crate) fn declaration_of<F: Float>(
    mut instance: Instance<F>,
    config: RenderConfig,
) -> Declaration {
    NodeRig::<F>::prepare(&mut instance.node, config)
        .expect("the node prepares")
        .declaration()
        .clone()
}

/// The latency, in frames, the node of a fresh instance declares.
fn latency_of<F: Float>(make: &mut impl FnMut() -> Instance<F>, config: RenderConfig) -> usize {
    declaration_of(make(), config).latency().get().get()
}

/// An impulse at frame `F` of the first signal input appears first at frame `F` plus the declared
/// latency.
///
/// The precondition is that the node's response to an impulse is not exactly zero at its first
/// frame: a node with an attack or a delay of its own fails it. A single frame of 1.0 is fed at
/// frame 37, in blocks of at most 64 frames; every output sample before the first nonzero one
/// must be exactly zero and the first nonzero one must be at 37 plus the latency.
///
/// # Panics
///
/// When the first response is at another frame, when there is none, or when the node has no
/// signal input.
pub(crate) fn impulse_arrives_at_latency<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    require!(
        shape.signals > 0,
        "the node has no signal input to feed an impulse to"
    );
    const AT: u64 = 37;
    let latency = latency_of(&mut make, config) as u64;
    let block = max_block(config).min(64);
    let blocks = ((AT + latency) as usize).div_ceil(block) + 3;
    let script: Vec<InputBlock> = (0..blocks)
        .map(|_| InputBlock::new(block, Source::Impulse(AT), Source::Silence))
        .collect();
    for pass in BOTH {
        let mut first: Option<u64> = None;
        through_rig(
            make(),
            config,
            shape,
            &script,
            pass,
            0,
            |_, frame0, rig, wiring| {
                if first.is_some() {
                    return;
                }
                first = wiring
                    .all_planes(rig)
                    .iter()
                    .filter_map(|plane| plane.iter().position(|&x| Into::<f64>::into(x) != 0.0))
                    .min()
                    .map(|i| frame0 + i as u64);
            },
        );
        let first =
            first.unwrap_or_else(|| vacuous!("the impulse at frame {AT} never reached an output"));
        require_eq!(
            first,
            AT + latency,
            "the first response is at frame {first}, the impulse at {AT} and the declared latency {latency}",
        );
    }
}

/// The tones [`fundamental_group_delay_is_latency`] reads, in hertz: the two ends of the band the
/// delay is read across, and one near the lower end that says which turn of the phase the upper one
/// is in.
const TONES: [f64; 3] = [200.0, 300.0, 2_000.0];

/// The peaks those tones are played at.
const LEVELS: [f64; 3] = [0.01, 0.1, 1.0];

/// How far the group delay may be from the declared latency, in frames. A hysteresis run at eight
/// times the graph's rate reads within 0.0015 frames at these tones: its loop is not quite closed
/// after a tenth of a second. Its readings at the two widths are within 0.000003 frames of each
/// other, because the phase is that of a sum over 4800 samples, so rounding at `f32` (6e-8 of a
/// sample) all but averages out, and one bound serves both.
const GROUP_DELAY_WITHIN: f64 = 0.01;

/// The group delay of the fundamental of a tone, from 200 Hz to 2 kHz, is the declared latency to
/// within a hundredth of a frame, at peaks of 0.01, 0.1 and 1.0.
///
/// This is the measure for an oversampled node over a rate-independent medium, such as magnetic
/// hysteresis, which no impulse reads: the medium keeps a remanence, a constant that never decays,
/// so the centroid [`impulse_is_centred_on_latency`] takes moves with the level and with how long
/// it reads. Under a sine such a medium answers with a fundamental whose gain and phase lag depend
/// on the peak and not on the frequency. The lag cancels in the difference of two phases, and what
/// is left, `-dphase / dfrequency`, is the delay of the filters around the medium. A node that
/// runs such a medium at the graph's own rate is off by what its coarse steps add, and is read by
/// [`impulse_arrives_at_latency`] in its place.
///
/// Each tone is fed to the first signal input for a fifth of a second; the phase is read over the
/// second tenth, a whole number of cycles of each. Every plane of every output is checked. The
/// phase at 300 Hz places the delay to within 240 frames of the declared one, which fixes the turn
/// of the phase at 2 kHz.
///
/// # Panics
///
/// When a plane has no fundamental, or its group delay is further than a hundredth of a frame from
/// the declared latency, or the node has no signal input.
pub(crate) fn fundamental_group_delay_is_latency<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    require!(
        shape.signals > 0,
        "the node has no signal input to feed a tone to"
    );
    let latency = latency_of(&mut make, config);
    let rate = config.sample_rate().get();
    let window = (rate / 10.0) as u64;
    let block = max_block(config);
    let blocks = (2 * window as usize).div_ceil(block);
    for level in LEVELS {
        // The phase of the fundamental of every plane at each tone, with the lag of the declared
        // latency taken out.
        let phases = TONES.map(|hertz| {
            let cycles = hertz / rate;
            let omega = TAU * cycles;
            let tone = Source::Tone {
                amplitude: level,
                cycles,
            };
            let script = vec![InputBlock::new(block, tone, Source::Silence); blocks];
            // The fundamental of every plane, against the sine and the cosine of the tone.
            let mut sums: Vec<(f64, f64)> = Vec::new();
            through_rig(
                make(),
                config,
                shape,
                &script,
                Pass::UNFLAGGED,
                0,
                |_, frame0, rig, wiring| {
                    for (at, plane) in wiring.all_planes(rig).iter().enumerate() {
                        if sums.len() <= at {
                            sums.push((0.0, 0.0));
                        }
                        for (n, &y) in plane.iter().enumerate() {
                            let frame = frame0 + n as u64;
                            if (window..2 * window).contains(&frame) {
                                let (sin, cos) = (omega * frame as f64).sin_cos();
                                sums[at].0 += Into::<f64>::into(y) * sin;
                                sums[at].1 += Into::<f64>::into(y) * cos;
                            }
                        }
                    }
                },
            );
            let phases: Vec<f64> = sums
                .into_iter()
                .enumerate()
                .map(|(plane, (sin, cos))| {
                    let peak = 2.0 * sin.hypot(cos) / window as f64;
                    require_that!(
                        peak > level * 1e-3,
                        "the tone of {hertz} Hz at {level} never reached plane {plane} of the outputs"
                    );
                    cos.atan2(sin) + omega * latency as f64
                })
                .collect();
            (omega, phases)
        });
        let [(low, at_low), (near, at_near), (high, at_high)] = phases;
        for (plane, ((at_low, at_near), at_high)) in
            at_low.into_iter().zip(at_near).zip(at_high).enumerate()
        {
            let turned = |phase: f64| (phase + PI).rem_euclid(TAU) - PI;
            // The frames the delay is past the latency: roughly from the near tone, then across
            // the band.
            let rough = -turned(at_near - at_low) / (near - low);
            let past = rough - turned(at_high - at_low + (high - low) * rough) / (high - low);
            let delay = latency as f64 + past;
            require!(
                past.abs() <= GROUP_DELAY_WITHIN,
                "plane {plane}, peak {level}: a group delay of {delay:.3} frames, and the node declares {latency}",
            );
        }
    }
}

/// How far the centre of a symmetric response may be from the declared latency: half a frame, and a
/// thousandth for the energy of the response beyond the frames that are read.
const HALF_A_FRAME: f64 = 0.5 + 1e-3;

/// The response to an impulse at frame `F` of the first signal input is centred on `F` plus the
/// declared latency, to within half a frame.
///
/// It reads a response that is symmetric about the latency and decays inside the frames read: that
/// of a linear-phase filter, or a pointwise curve of one. A circuit with a state of its own, such
/// as a capacitor, adds its own delay to the centre, and passes only while that is under half a
/// frame. It does not read a node whose output keeps what the impulse left, such as a hysteresis,
/// whose remanence never decays: [`fundamental_group_delay_is_latency`] does.
///
/// [`impulse_arrives_at_latency`] holds for a causal response, whose first frame is the latency. A
/// linear-phase filter (a half-band oversampler, an interpolator) answers before its centre, and
/// the centre of a symmetric response is the delay it has. The centre is the centroid of the
/// energy, `sum(n y(n)^2) / sum(y(n)^2)` over the frames of the response, which is the centre of
/// any response that is symmetric about a frame or a half frame, and a pointwise curve applied to a
/// symmetric response keeps it symmetric. A declared latency is a whole number of frames, so a
/// response whose centre is a half frame later (the mean of two inputs) declares the frame it
/// rounds to: the bound is half a frame.
///
/// A single frame of 1.0 is fed at frame 37 in blocks of at most 64 frames, for long enough for a
/// response that ends as far after its centre as the latency is before it. Every plane of every
/// output is checked.
///
/// # Panics
///
/// When a plane has no energy, or its centroid is further than half a frame from `37 + latency`, or
/// the node has no signal input.
pub(crate) fn impulse_is_centred_on_latency<F: Float>(
    make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    centred(make, shape, config, None);
}

/// As [`impulse_is_centred_on_latency`], on the planes of the audio output at `output` (from 0, in
/// the order the node declares them) alone: for a node that splits its input between outputs, one
/// of which holds nothing of an impulse.
///
/// # Panics
///
/// As [`impulse_is_centred_on_latency`], and when the node has no audio output at `output`.
pub(crate) fn impulse_on_output_is_centred_on_latency<F: Float>(
    make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    output: usize,
) {
    centred(make, shape, config, Some(output));
}

/// The centre of the response of every plane, or of the planes of the output `only`.
fn centred<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    only: Option<usize>,
) {
    require!(
        shape.signals > 0,
        "the node has no signal input to feed an impulse to"
    );
    const AT: u64 = 37;
    let latency = latency_of(&mut make, config) as u64;
    let block = max_block(config).min(64);
    let blocks = ((AT + 2 * latency) as usize).div_ceil(block) + 3;
    let script: Vec<InputBlock> = (0..blocks)
        .map(|_| InputBlock::new(block, Source::Impulse(AT), Source::Silence))
        .collect();
    for pass in BOTH {
        // The energy and its first moment of every plane of every output.
        let mut moments: Vec<(f64, f64)> = Vec::new();
        through_rig(
            make(),
            config,
            shape,
            &script,
            pass,
            0,
            |_, frame0, rig, wiring| {
                if let Some(output) = only {
                    require!(
                        output < wiring.outputs.len(),
                        "the node has no audio output {output}"
                    );
                }
                let planes: Vec<Vec<F>> = (0..wiring.outputs.len())
                    .filter(|&position| only.is_none_or(|output| position == output))
                    .flat_map(|position| wiring.planes(rig, position))
                    .collect();
                for (at, plane) in planes.iter().enumerate() {
                    if moments.len() <= at {
                        moments.push((0.0, 0.0));
                    }
                    for (n, &y) in plane.iter().enumerate() {
                        let energy = Into::<f64>::into(y).powi(2);
                        moments[at].0 += energy;
                        moments[at].1 += energy * (frame0 + n as u64) as f64;
                    }
                }
            },
        );
        let want = (AT + latency) as f64;
        for (plane, (energy, moment)) in moments.into_iter().enumerate() {
            require_that!(
                energy > 0.0,
                "the impulse at frame {AT} never reached plane {plane} of the outputs"
            );
            let centre = moment / energy;
            require!(
                (centre - want).abs() <= HALF_A_FRAME,
                "plane {plane}: the response is centred on frame {centre:.3}, the impulse at {AT} and the declared latency {latency} put it at {want}",
            );
        }
    }
}

/// The blocks between the write of [`change_while_skipped_is_heard`] and the sound that follows it,
/// for a node a write does not wake.
const BLOCKS_FROM_WRITE_TO_SOUND: usize = 100;

/// The blocks between the write and the sound: short enough for a ramp of
/// a few milliseconds to be unfinished when the sound comes, and long enough for it to be done.
const WAKING_LEADS: [usize; 4] = [1, 2, 3, BLOCKS_FROM_WRITE_TO_SOUND];

/// The blocks between the write and the sound of the second script of [`every_change_wakes`]: long
/// enough for what the write moved to come to rest and the node to be skipped again.
const BLOCKS_TO_REST_AGAIN: usize = 200;

/// The blocks in which a node that was not skipped again in [`BLOCKS_TO_REST_AGAIN`] is looked at
/// once more, to say why.
const BLOCKS_TO_SEE_IT_REST: usize = 4_000;

/// The blocks of sound before the silence of a [`Gap`].
const BLOCKS_BEFORE_THE_SILENCE: usize = 4;

/// A long silence between two stretches of sound, in which a check expects the node to be skipped.
///
/// # Examples
///
/// ```
/// use tutti_graph_contract::Gap;
///
/// // 120 blocks of 64 frames of silence.
/// let gap = Gap::new(120);
/// assert_eq!(gap.resume_frame(), (4 + 120) * 64);
/// ```
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gap {
    /// What every signal input reads while there is sound.
    pub signal: Source,
    /// The frames of each block.
    pub block: usize,
    /// The blocks of silence: more than 100 and the node's tail.
    pub silent: usize,
    /// The blocks of sound after the silence.
    pub after: usize,
    /// Whether the node the output is compared with, called in every block, has its silent inputs
    /// marked silent. A node whose state moves by
    /// whether an input is marked (a source, whose phase stands while its amplitude reads zero)
    /// needs it; any other is compared with a node that reads every input, and so never reports.
    pub marked_reference: bool,
    /// Whether the sound after the silence stops for `after` blocks and comes back.
    stops: bool,
}

impl Gap {
    /// Returns a gap of `silent` blocks, between blocks of 64 frames of noise.
    ///
    /// Four blocks of sound come before it and four after. Make it longer than the node's tail, or
    /// the node is never skipped and the check says it exercised nothing.
    ///
    /// See [`Gap`] for an example.
    #[must_use]
    pub const fn new(silent: usize) -> Self {
        Self {
            signal: Source::Noise(0.5),
            block: 64,
            silent,
            after: 4,
            marked_reference: false,
            stops: false,
        }
    }

    /// Plays `signal` on the signal inputs where there is sound.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_contract::{Gap, Source};
    ///
    /// let gap = Gap::new(120).with_signal(Source::Sine(0.01));
    /// assert_eq!(gap.signal, Source::Sine(0.01));
    /// ```
    #[must_use]
    pub const fn with_signal(mut self, signal: Source) -> Self {
        self.signal = signal;
        self
    }

    /// Plays blocks of `block` frames.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_contract::Gap;
    ///
    /// let gap = Gap::new(120).with_block(128);
    /// assert_eq!(gap.block, 128);
    /// ```
    #[must_use]
    pub const fn with_block(mut self, block: usize) -> Self {
        self.block = block;
        self
    }

    /// Plays `after` blocks of sound once the silence is over.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_contract::Gap;
    ///
    /// let gap = Gap::new(120).with_after(32);
    /// assert_eq!(gap.after, 32);
    /// ```
    #[must_use]
    pub const fn with_after(mut self, after: usize) -> Self {
        self.after = after;
        self
    }

    /// Compares against a node whose silent inputs are marked silent, as those of the skipped one
    /// are.
    ///
    /// A check compares the skipped node with one called in every block, which reads every input.
    /// Use this for a node that behaves by whether an input is marked, such as a source whose phase
    /// stands while its level reads zero.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_contract::Gap;
    ///
    /// let gap = Gap::new(120).with_marked_reference();
    /// assert!(gap.marked_reference);
    /// ```
    #[must_use]
    pub const fn with_marked_reference(mut self) -> Self {
        self.marked_reference = true;
        self
    }

    /// Returns the frame at which the sound after the silence starts.
    ///
    /// A check of a node with its own events places those that are to sound again from this frame.
    /// See [`Gap`] for an example.
    #[must_use]
    pub fn resume_frame(self) -> u64 {
        (self.resume_block() * self.block) as u64
    }

    /// The first block of the sound that follows the silence.
    fn resume_block(self) -> usize {
        BLOCKS_BEFORE_THE_SILENCE + self.silent
    }

    fn steps(self) -> Vec<InputBlock> {
        let step = |signal| InputBlock::new(self.block, signal, Source::Silence);
        let mut steps = vec![step(self.signal); BLOCKS_BEFORE_THE_SILENCE];
        steps.extend(vec![step(Source::Silence); self.silent]);
        steps.extend(vec![step(self.signal); self.after]);
        if self.stops {
            steps.extend(vec![step(Source::Silence); self.after]);
            steps.extend(vec![step(self.signal); self.after]);
        }
        steps
    }
}

/// The largest difference of two streams of blocks, with the block and the sample it is at.
fn furthest(a: &[Given], b: &[Given]) -> (f64, usize, usize) {
    let mut worst = (0.0, 0, 0);
    for (block, (a, b)) in a.iter().zip(b).enumerate() {
        for (at, (&a, &b)) in a.audio.iter().zip(&b.audio).enumerate() {
            let apart = (f64::from_bits(a) - f64::from_bits(b)).abs();
            // A NaN is as far apart as can be.
            let apart = if apart.is_nan() { f64::INFINITY } else { apart };
            if apart > worst.0 {
                worst = (apart, block, at);
            }
        }
    }
    worst
}

/// Panics unless what was written (`cause`) changes the sound by more than ten times `bound` (and a
/// millionth) or changes an event: a write that is not heard at all cannot be seen to be dropped.
fn assert_heard(written: &[Given], unwritten: &[Given], bound: f64, cause: &str) {
    let (apart, ..) = furthest(written, unwritten);
    require_that!(
        is_heard(written, unwritten, bound),
        "the {cause} changes the sound that follows it by {apart:e} at most: the check would compare nothing"
    );
}

/// The node called in every block, with no report honoured.
const fn reference_pass(script: Gap) -> Pass {
    if script.marked_reference {
        Pass::FLAGGED
    } else {
        Pass::UNFLAGGED
    }
}

/// Plays the node of `instance`, whose write lands at the start of block `write`, as the renderer
/// calls it, and returns the output from that block on with whether each of those blocks was
/// skipped.
///
/// Panics unless the node was skipped in the block before the write, so it had reported idle and
/// the write lands while it sleeps, and is called in the write's block.
fn woken_from<F: Float>(
    instance: Instance<F>,
    config: RenderConfig,
    shape: Shape,
    script: Gap,
    write: usize,
    what: &str,
) -> (Vec<Given>, Vec<bool>) {
    let (mut heard, mut skipped) = (Vec::new(), Vec::new());
    through_rig(
        instance,
        config,
        shape,
        &script.steps(),
        Pass::HONOURING,
        0,
        |block, start, rig, wiring| {
            if block + 1 == write {
                require_that!(
                    rig.is_skipped(),
                    "{what}: block {block}: the node is not skipped in the block before the write, so the check would compare nothing"
                );
            }
            if block == write {
                require!(
                    !rig.is_skipped(),
                    "{what}: block {block}: the write does not wake the node"
                );
            }
            if block >= write {
                heard.push(given(rig, wiring, start));
                skipped.push(rig.is_skipped());
            }
        },
    );
    (heard, skipped)
}

/// The blocks after its write at which the node of `instance`, written at the start of block
/// `write` of `script` and given [`BLOCKS_TO_SEE_IT_REST`] more of the silence, is first skipped.
fn rests_after<F: Float>(
    instance: Instance<F>,
    config: RenderConfig,
    shape: Shape,
    script: Gap,
    write: usize,
    what: &str,
) -> Option<usize> {
    let longer = Gap {
        silent: script.silent + BLOCKS_TO_SEE_IT_REST,
        ..script
    };
    let (_, skipped) = woken_from(instance, config, shape, longer, write, what);
    skipped
        .iter()
        .take(longer.resume_block() - write)
        .position(|&skipped| skipped)
}

/// The output of the node of `instance` from block `from` on, called in every block.
fn called_from<F: Float>(
    instance: Instance<F>,
    config: RenderConfig,
    shape: Shape,
    script: Gap,
    from: usize,
) -> Vec<Given> {
    let mut blocks = bits_of(
        instance,
        config,
        shape,
        &script.steps(),
        reference_pass(script),
    )
    .0;
    blocks.split_off(from)
}

/// Panics where `heard`, the output from the block of the write or event (`cause`) on, is further
/// than `bound` from `want`, or gives another event.
fn assert_as_called(heard: &[Given], want: &[Given], bound: f64, what: &str, cause: &str) {
    let (apart, block, sample) = furthest(heard, want);
    require!(
        apart <= bound,
        "{what}: block {block} from the {cause}, output sample {sample}: skipped until the {cause} the node gives {:e}, called all along {:e}",
        f64::from_bits(heard[block].audio[sample]),
        f64::from_bits(want[block].audio[sample]),
    );
    for (block, (heard, want)) in heard.iter().zip(want).enumerate() {
        assert_same_events(
            &heard.events,
            &want.events,
            &format!(
                "{what}: block {block} from the {cause}, skipped until the {cause} against called all along"
            ),
        );
    }
}

/// The block `lead` blocks before the sound of `script`.
fn block_of_lead(script: Gap, lead: usize) -> usize {
    require!(
        script.silent > lead + 1,
        "the silence is {} blocks, too short for a write {lead} before its end",
        script.silent
    );
    script.resume_block() - lead
}

/// The frames of each call around the write of [`assert_heard_in_short_calls`]: a node that takes a
/// cell at every 16th frame has calls without one in blocks of 1 and of 4.
const SHORT_CALLS: [usize; 3] = [1, 4, 16];

/// The spacing of the points at which a node that reads its cells on a grid reads them.
const CELL_GRID: usize = 16;

/// The frames of silence in short calls after the write: long enough to reach a point of the grid
/// and to run a glide of a few milliseconds.
const FRAMES_AFTER_A_SHORT_WRITE: usize = 256;

/// The node `written` gives, its write done at a given frame, is heard alike skipped and called all
/// along when the write lands in a short call while it rests.
///
/// After the silence of `script`, which the node sleeps through, come calls of each of
/// [`SHORT_CALLS`] frames: up to the write, the write's own, which starts just after a point of the
/// grid where it is short enough to hold none, and [`FRAMES_AFTER_A_SHORT_WRITE`] more. Then what
/// `script` has from the sound on, so a script long enough to hear a change in a late node hears it
/// here too. `written` takes the frame of the write. The events the node is given from the frame
/// the sound of `script` comes back at move with the sound.
fn assert_heard_in_short_calls<F: Float>(
    mut written: impl FnMut(u64) -> Instance<F>,
    config: RenderConfig,
    shape: Shape,
    script: Gap,
    bound: f64,
    change: &str,
) {
    for call in SHORT_CALLS {
        let call = call.min(max_block(config));
        let block = |frames, signal| InputBlock::new(frames, signal, Source::Silence);
        let mut steps = script.steps();
        steps.truncate(script.resume_block());
        let silent_from = script.resume_frame() as usize;
        // One frame past a point of the grid for a call of 1, `call` frames past one otherwise.
        let past = call % CELL_GRID;
        let at = (silent_from + call).next_multiple_of(CELL_GRID) + past;
        let mut frame = silent_from;
        while frame < at {
            let frames = match (at - frame) % call {
                0 => call,
                part => part,
            };
            steps.push(block(frames, Source::Silence));
            frame += frames;
        }
        let write = steps.len();
        let calls = 1 + FRAMES_AFTER_A_SHORT_WRITE.div_ceil(call);
        steps.extend(vec![block(call, Source::Silence); calls]);
        let resume = at + calls * call;
        steps.extend_from_slice(&script.steps()[script.resume_block()..]);
        let what = format!("{change} in a call of {call} frames");
        let back = script.resume_frame();
        let mut written = || {
            let mut instance = written(at as u64);
            instance.delay_events_from(back, resume - back as usize);
            instance
        };

        let (mut heard, mut skipped) = (Vec::new(), Vec::new());
        through_rig(
            written(),
            config,
            shape,
            &steps,
            Pass::HONOURING,
            0,
            |block, start, rig, wiring| {
                if block + 1 == write {
                    require_that!(
                        rig.is_skipped(),
                        "{what}: the node is not skipped in the call before the write, so the check would compare nothing"
                    );
                }
                if block == write {
                    require!(
                        !rig.is_skipped(),
                        "{what}: the write does not wake the node"
                    );
                }
                if block >= write {
                    heard.push(given(rig, wiring, start));
                    skipped.push(rig.is_skipped());
                }
            },
        );
        let mut called = bits_of(written(), config, shape, &steps, reference_pass(script)).0;
        let called = called.split_off(write);
        // As in [`every_change_wakes`]: a node that rests where the sound stops may clear what it
        // holds, so what follows is not compared.
        let end = skipped
            .iter()
            .enumerate()
            .position(|(at, &skipped)| script.stops && at > calls && skipped)
            .unwrap_or(heard.len());
        assert_as_called(&heard[..end], &called[..end], bound, &what, "write");
    }
}

/// The node of `make` with its write done at the start of block `write` of `script`.
fn written_at<F: Float, W: FnOnce() + 'static>(
    make: &mut impl FnMut() -> (Instance<F>, W),
    script: Gap,
    write: usize,
) -> Instance<F> {
    let (instance, store) = make();
    instance.with_tweak_at((write * script.block) as u64, store)
}

/// A cell written while the node is skipped wakes it and is heard from the write's block on: the
/// output from that block on is within `bound` of the output of a node that was never skipped and
/// had the same write at the same graph frame.
///
/// `make` gives a fresh node and the write of its cell. The node is rendered through `script`
/// ([`Gap`]) as the renderer calls it, until it reports idle and is skipped, the cell is
/// written 1, 2, 3 and 100 blocks before the sound comes back, and it is called in the write's
/// block. The reference is the same node called for every block, so it never reports and runs the
/// whole silence. The node moves on by the frames it was skipped for before it reads the cell, so a
/// ramp the write starts is where a node called all along has it. A node whose clearing differs
/// from running the silence gives a `bound` that covers what is left of its ring, and 0 otherwise.
///
/// # Panics
///
/// When the node is not skipped up to the write, is not called in the write's block, when the write
/// changes nothing a listener could hear, or when a sample is further than `bound` from the
/// reference.
pub(crate) fn change_while_skipped_is_heard<F: Float, W: FnOnce() + 'static>(
    mut make: impl FnMut() -> (Instance<F>, W),
    shape: Shape,
    config: RenderConfig,
    script: Gap,
    bound: f64,
) {
    for lead in WAKING_LEADS {
        let what = format!("a write {lead} blocks before the sound");
        let write = block_of_lead(script, lead);
        let (heard, _) = woken_from(
            written_at(&mut make, script, write),
            config,
            shape,
            script,
            write,
            &what,
        );
        let called = called_from(
            written_at(&mut make, script, write),
            config,
            shape,
            script,
            write,
        );
        assert_heard(
            &called,
            &called_from(make().0, config, shape, script, write),
            bound,
            "write",
        );
        assert_as_called(&heard, &called, bound, &what, "write");
    }
    assert_heard_in_short_calls(
        |at| {
            let (instance, store) = make();
            instance.with_tweak_at(at, store)
        },
        config,
        shape,
        script,
        bound,
        "a write",
    );
}

/// One knob or setting of a node, turned while the node is skipped.
///
/// # Examples
///
/// ```
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// use std::sync::atomic::Ordering;
/// use tutti_graph_contract::Change;
///
/// let (_gate, level) = Gate::new();
/// let turn = Change::new("level", move || level.store(0.5_f32.to_bits(), Ordering::Relaxed));
/// # let _ = turn;
/// ```
pub struct Change {
    name: &'static str,
    write: Box<dyn FnOnce()>,
    sounds: bool,
    unheard: Option<&'static str>,
}

impl fmt::Debug for Change {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Change")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl Change {
    /// Returns the change `name`: `write` stores a value other than the one the node holds.
    ///
    /// The name is what a failure calls it. See [`Change`] for an example.
    #[must_use]
    pub fn new(name: &'static str, write: impl FnOnce() + 'static) -> Self {
        Self {
            name,
            write: Box::new(write),
            sounds: false,
            unheard: None,
        }
    }

    /// Says that the change makes the node sound with silent inputs, as raising a source's level
    /// does.
    ///
    /// The check then does not expect the node to be skipped again after it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_contract::Change;
    ///
    /// let turn = Change::new("level", || {}).with_sound();
    /// # let _ = turn;
    /// ```
    #[must_use]
    pub fn with_sound(mut self) -> Self {
        self.sounds = true;
        self
    }

    /// Says that the change cannot be heard in what the check plays, for `reason`, such as a
    /// release that only acts on a signal louder than the check gives.
    ///
    /// The check then holds the node to being woken by it and no more. It refuses a change so
    /// marked that it does hear in the sound it compares.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_contract::Change;
    ///
    /// let turn = Change::new("release", || {}).cannot_be_heard("the signal is under its threshold");
    /// # let _ = turn;
    /// ```
    #[must_use]
    pub fn cannot_be_heard(mut self, reason: &'static str) -> Self {
        self.unheard = Some(reason);
        self
    }
}

/// The script of [`every_change_wakes`] for the change `cell`: the first of `script` and longer
/// ones in which the change is heard, or `script` for a change said not to be heard.
///
/// A change is heard where the node written and the node not written, both called in every block,
/// differ. It is listened for after the silence as long as `script` has the sound, and where that
/// is not enough, once in three stretches of the node's `answer` (its latency and twice its longest
/// delay) and a second each, the middle one silent.
///
/// Panics when the change is heard in none and does not say so, or is heard in one and says that
/// it cannot be.
fn script_that_hears<F: Float>(
    make: &mut impl FnMut() -> (Instance<F>, Vec<Change>),
    cell: usize,
    (shape, config, script): (Shape, RenderConfig, Gap),
    (answer, rate): (usize, usize),
    bound: f64,
    unwritten: &mut Vec<(Gap, Vec<Given>)>,
) -> Gap {
    let blocks = |frames: usize| frames.div_ceil(script.block);
    let mut longer = vec![script];
    // And once with the sound stopping and coming back, for what acts where a sound ends.
    let stopping = Gap {
        stops: true,
        ..script.with_after(script.after.max(blocks(answer + rate)))
    };
    longer.push(stopping);
    let write = block_of_lead(script, 1);
    for heard_in in longer {
        let (instance, mut writes) = make();
        let Change {
            name,
            write: store,
            unheard,
            ..
        } = writes.swap_remove(cell);
        let at = (write * script.block) as u64;
        let written = called_from(
            instance.with_tweak_at(at, store),
            config,
            shape,
            heard_in,
            write,
        );
        let known = unwritten.iter().position(|(script, _)| *script == heard_in);
        let known = known.unwrap_or_else(|| {
            let blocks = called_from(make().0, config, shape, heard_in, write);
            unwritten.push((heard_in, blocks));
            unwritten.len() - 1
        });
        if is_heard(&written, &unwritten[known].1, bound) {
            require!(
                unheard.is_none(),
                "change `{name}` is said not to be heard ({}), and it is",
                unheard.unwrap_or_default(),
            );
            return heard_in;
        }
        if heard_in == stopping && unheard.is_none() {
            broke!(
                "change `{name}` is not heard: written or not, the node gives the same for {} frames from the write. Either the node does not apply it, or the check's sound cannot show it: give the case a sound that does (`with_sound`), or say why it cannot be heard (`Change::cannot_be_heard`)",
                written
                    .iter()
                    .map(|block| block.end - block.start)
                    .sum::<u64>(),
            );
        }
    }
    script
}

/// Whether `written` differs from `unwritten` by more than ten times `bound` (and a millionth), or
/// in an event.
fn is_heard(written: &[Given], unwritten: &[Given], bound: f64) -> bool {
    let (apart, ..) = furthest(written, unwritten);
    apart > (10.0 * bound).max(1e-6) || event_stream(written) != event_stream(unwritten)
}

/// Every cell of a node wakes it: a write to each one, alone, while the node is skipped, has the
/// node called in the write's block, giving the output of a node called all along within `bound`.
///
/// `make` gives a fresh node and a write for every cell, in the same order each time: one for each
/// control input the declaration has (`shape.controls`) and one for each of the `settings`, the
/// cells with no control input. A test builds the list by destructuring the node's controls with no
/// `..`, so that a new cell is a compile error until it has a write, and the count here fails a
/// node whose declaration has a control input the list does not cover.
///
/// Each write is made 1 and 2 blocks before the sound of `script`, and again 200 blocks before it,
/// after which the node has to be skipped once more before the sound, unless the write
/// [`sounds`](Change::with_sound): a node that keeps waking for a value it has read, or never
/// reads it, is never skipped again. Each change is made in short calls too
/// ([`assert_heard_in_short_calls`]).
///
/// # Panics
///
/// When the list is not of `shape.controls + settings` writes, the node is not skipped up to a
/// write, a write does not wake it, it is not skipped again where it has to be, or a sample is
/// further than `bound` from the node called all along.
pub(crate) fn every_change_wakes<F: Float>(
    mut make: impl FnMut() -> (Instance<F>, Vec<Change>),
    shape: Shape,
    settings: usize,
    config: RenderConfig,
    script: Gap,
    bound: f64,
) {
    let mut make = move || {
        let (mut instance, writes) = make();
        instance.repeat_events_from(script.resume_frame());
        (instance, writes)
    };
    let cells = make().1.len();
    require_eq!(
        cells,
        shape.controls + settings,
        "{cells} changes for a node of {} control inputs and {settings} settings",
        shape.controls,
    );
    let (latency, longest_delay) = {
        let instance = make().0;
        let longest_delay = instance.longest_delay;
        let latency = declaration_of(instance, config).latency().get().get();
        (latency, longest_delay)
    };
    let rate = config.sample_rate().get() as usize;
    // What is heard is judged only in a silence in which the node rests. In a shorter one the
    // sound from before is still playing when it comes back, and a change acts on another sound.
    let earliest = block_of_lead(script, BLOCKS_TO_REST_AGAIN);
    through_rig(
        make().0,
        config,
        shape,
        &script.steps(),
        Pass::HONOURING,
        0,
        |block, _, rig, _| {
            if block + 1 == earliest {
                require_that!(
                    rig.is_skipped(),
                    "block {block}: the node is not skipped {BLOCKS_TO_REST_AGAIN} blocks before the sound, with nothing written, so the check would compare nothing"
                );
            }
        },
    );
    // What the node not written gives for each script listened to, which every change shares.
    let mut unwritten = Vec::new();
    for cell in 0..cells {
        let script = script_that_hears(
            &mut make,
            cell,
            (shape, config, script),
            (latency + 2 * longest_delay, rate),
            bound,
            &mut unwritten,
        );
        // 2 blocks: a ramp of a few milliseconds the write starts is then unfinished when the sound
        // comes, in a block the node was not woken in.
        for lead in [1, 2, BLOCKS_TO_REST_AGAIN] {
            let write = block_of_lead(script, lead);
            let mut written = || {
                let (instance, mut writes) = make();
                let Change {
                    name,
                    write: store,
                    sounds,
                    ..
                } = writes.swap_remove(cell);
                let at = (write * script.block) as u64;
                (instance.with_tweak_at(at, store), name, sounds)
            };
            let (instance, name, sounds) = written();
            let what = format!("change `{name}` written {lead} blocks before the sound");
            let (heard, skipped) = woken_from(instance, config, shape, script, write, &what);
            // The last block before the sound.
            if lead == BLOCKS_TO_REST_AGAIN && !sounds && !skipped[lead - 1] {
                let why = match rests_after(written().0, config, shape, script, write, &what) {
                    Some(blocks) => format!(
                        "it is after {blocks} blocks, so its tail after this write is longer than the check gives it. Set shorter times on the knobs of the case, such as a release or a decay, so that it rests within {BLOCKS_TO_REST_AGAIN} blocks of {} frames",
                        script.block,
                    ),
                    None => format!(
                        "nor within {BLOCKS_TO_SEE_IT_REST} blocks: it keeps waking for a value it has read, or never reads it, or its tail is longer than that"
                    ),
                };
                broke!("{what}: the node is not skipped again before the sound: {why}");
            }
            let called = called_from(written().0, config, shape, script, write);
            // Where the sound stops and comes back, a node that rests in the stop may clear what
            // it holds: what follows is not compared.
            let end = skipped
                .iter()
                .enumerate()
                .position(|(at, &skipped)| script.stops && at > lead && skipped)
                .unwrap_or(heard.len());
            assert_as_called(&heard[..end], &called[..end], bound, &what, "write");
        }
        let name = make().1[cell].name;
        assert_heard_in_short_calls(
            |at| {
                let (instance, mut writes) = make();
                let store = writes.swap_remove(cell).write;
                instance.with_tweak_at(at, store)
            },
            config,
            shape,
            script,
            bound,
            &format!("change `{name}` written"),
        );
    }
}

/// An event that arrives while the node is skipped wakes it, and acts from its frame on: the output
/// from the event's block on is within `bound` of the output of a node that was never skipped and
/// got the same event at the same graph frame.
///
/// `make` gives a fresh node with the events that put it to sleep and whatever it plays later (see
/// [`Instance::with_events`] and [`Gap::resume_frame`]); the check adds `event` to the event
/// input `port`. It lands 1, 2, 3 and 100 blocks before the sound comes back, at the first, a
/// middle and the last frame of its block. The reference is the same node called for every block.
/// Before the event's frame the node with the event gives the bits of the node without it.
///
/// # Panics
///
/// When the node is not skipped in the block before the event's, a sample before the event's frame
/// differs from the node without it, the event changes nothing a listener could hear, or a sample
/// is further than `bound` from the reference.
pub(crate) fn event_while_skipped_is_heard<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    port: usize,
    event: Ump,
    shape: Shape,
    config: RenderConfig,
    script: Gap,
    bound: f64,
) {
    for lead in WAKING_LEADS {
        let block = block_of_lead(script, lead);
        for offset in [0, script.block / 2, script.block - 1] {
            let what = format!("an event at frame {offset} of the block {lead} before the sound");
            let at = Samples::new(block * script.block + offset);
            let mut with_event = || make().with_events(port, [Timed::new(at, event)]);
            let (heard, _) = woken_from(with_event(), config, shape, script, block, &what);
            let called = called_from(with_event(), config, shape, script, block);
            let without = called_from(make(), config, shape, script, block);
            let before = |block: &Given| -> Vec<Emitted> {
                let at = at.get() as u64;
                block
                    .events
                    .iter()
                    .filter(|event| event.frame < at)
                    .copied()
                    .collect()
            };
            assert_same_events(
                &before(&called[0]),
                &before(&without[0]),
                &format!(
                    "{what}: the node acts before the event's frame, with the event against without it"
                ),
            );
            // The planes of a block follow one another, each `script.block` long.
            let early = called[0]
                .audio
                .iter()
                .zip(&without[0].audio)
                .enumerate()
                .find(|&(sample, (&a, &b))| {
                    sample % script.block < offset && !is_same_sample(a, b)
                });
            if let Some((sample, (&a, &b))) = early {
                broke!(
                    "{what}: the node acts before the event's frame: at frame {} it gives {:e}, without the event {:e}",
                    sample % script.block,
                    f64::from_bits(a),
                    f64::from_bits(b),
                );
            }
            assert_heard(&called, &without, bound, "event");
            assert_as_called(&heard, &called, bound, &what, "event");
        }
    }
}

/// How much of what [`idle_is_honest`](crate::idle_is_honest) played was skipped.
///
/// See [`idle_is_honest`](crate::idle_is_honest) for an example.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdleSummary {
    /// The blocks of the script.
    pub blocks: usize,
    /// The blocks the rig skipped because the node had reported idle.
    pub skipped: usize,
}

/// The frames of sound ahead of the silence cut into short blocks, at least.
const SOUND_BEFORE_SHORT_BLOCKS: usize = 512;

/// The frames of a block as the callers of the checks cut it.
const USUAL_BLOCK: usize = 64;

/// The frames from the start of a script that are cut into short blocks, at most, and the longest
/// silence that is.
const MOST_IN_SHORT_BLOCKS: usize = 1 << 17;

/// The frames cut into short blocks at the end of a silence longer than
/// [`MOST_IN_SHORT_BLOCKS`]: up to the report and past it.
const SHORT_AT_THE_END: usize = 1 << 13;

/// Panics where `honoured` is further from `whole`, the same script played to a node never told
/// that its signal is silent, than the idle floor (`Idle::FLOOR` of `tutti-graph-idle`, -120 dB,
/// with 20 dB of margin for a tail that follows a control moving during the ring-out), of the
/// loudest output so far and of a full-scale 1.0.
///
/// Once the node has reported and sound comes back, the rest is not read: a node may clear what it
/// holds as it reports, such as the phase of an oscillator, and what comes after then differs.
/// `cut` begins the message where the script was not cut as the caller cut it.
fn assert_nothing_is_cut_off(whole: &[Given], honoured: &[Given], cut: &str) {
    let mut loudest: f64 = 1.0;
    let (mut has_reported, mut was_quiet) = (false, false);
    for (whole, honoured) in whole.iter().zip(honoured) {
        if has_reported && was_quiet && !honoured.is_quiet {
            return;
        }
        let bound = IDLE_FLOOR * loudest;
        for (at, (&a, &b)) in whole.audio.iter().zip(&honoured.audio).enumerate() {
            let (want, got) = (f64::from_bits(a), f64::from_bits(b));
            if !is_same_sample(a, b) && (want - got).abs() > bound {
                failure::stop(Stop::Broke(
                    Some(whole.start),
                    format!(
                        "{cut}the block at frame {}, output sample {at}: honouring the idle reports gives {got:e} where a node never told that its signal is silent gives {want:e}: it reports idle with sound left to play, so the tail is too short. The node never told of silence was given {UNHEARD:e} in place of zero: a node that is right to answer that otherwise, such as a comparator or a normaliser with no floor, has this check left out (`NodeCheck::leave_out`, or no call of `idle_is_honest`)",
                        whole.start,
                    ),
                ));
            }
            loudest = loudest.max(want.abs());
        }
        assert_same_events(
            &whole.events,
            &honoured.events,
            &format!(
                "{cut}a node never told that its signal is silent against honouring the idle reports"
            ),
        );
        has_reported |= honoured.has_reported;
        was_quiet = honoured.is_quiet;
    }
}

/// Panics at an event a node called all along gives after it reported idle, with every input
/// still silent and no event given to it: it had promised to give nothing more.
fn assert_no_event_follows_a_report(ignored: &[Given]) {
    for (before, block) in ignored.iter().zip(ignored.iter().skip(1)) {
        if before.has_reported
            && block.is_quiet
            && !block.had_events
            && let Some(event) = block.events.first()
        {
            broke!("{event:?} comes after the node reported idle");
        }
    }
}

/// Whether a check's script gives nothing in `step`: no signal, and no control. A generator's
/// notes are given where its first signal is not silent.
fn is_quiet_step(step: &InputBlock, shape: Shape) -> bool {
    step.signals[..shape.signals.max(1)]
        .iter()
        .chain(&step.controls[..shape.controls])
        .all(|&source| source == Source::Silence)
}

/// `script` with `frames` more of silence at the end of each silent stretch.
fn with_longer_silences(script: &[InputBlock], shape: Shape, frames: usize) -> Vec<InputBlock> {
    let mut longer = Vec::with_capacity(script.len());
    for (at, step) in script.iter().enumerate() {
        longer.push(*step);
        let is_last_of_a_silence = is_quiet_step(step, shape)
            && script
                .get(at + 1)
                .is_none_or(|next| !is_quiet_step(next, shape));
        if is_last_of_a_silence && frames > 0 {
            longer.extend(std::iter::repeat_n(
                *step,
                frames.div_ceil(step.frames.max(1)),
            ));
        }
    }
    longer
}

/// The block at which the last silent stretch of `script` begins, where it has more than one.
fn last_of_several_silences(script: &[InputBlock], shape: Shape) -> Option<usize> {
    let mut starts = (0..script.len()).filter(|&at| {
        is_quiet_step(&script[at], shape) && (at == 0 || !is_quiet_step(&script[at - 1], shape))
    });
    let first = starts.next();
    starts.next_back().filter(|&last| Some(last) != first)
}

/// The frames of silence the node had before it first reported, the longest over the silent
/// stretches of a run that honoured its reports. 0 where it reported in none.
fn silence_before_the_report(honoured: &[Given]) -> usize {
    let (mut longest, mut since, mut has_reported) = (0, None, false);
    for block in honoured {
        if !block.is_quiet {
            (since, has_reported) = (None, false);
            continue;
        }
        let start = *since.get_or_insert(block.start);
        if block.has_reported && !has_reported {
            has_reported = true;
            longest = longest.max(usize::try_from(block.end - start).unwrap_or(usize::MAX));
        }
    }
    longest
}

/// `script` with blocks of 1 frame from its start, for [`MOST_IN_SHORT_BLOCKS`], and around each of
/// `reports`: from two blocks of `longest` before the block it was made in to two after. The rest
/// is in blocks of at most `longest`. Every frame of `script` is played.
fn short_around(
    script: &[InputBlock],
    longest: usize,
    reports: &[(usize, usize)],
) -> Vec<InputBlock> {
    let mut short: Vec<(usize, usize)> = std::iter::once((0, MOST_IN_SHORT_BLOCKS))
        .chain(
            reports
                .iter()
                .map(|&(start, end)| (start.saturating_sub(2 * longest), end + 2 * longest)),
        )
        .collect();
    short.sort_unstable();
    let (mut cut, mut at, mut next) = (Vec::new(), 0, 0);
    for step in script {
        let mut left = step.frames;
        while left > 0 {
            while short.get(next).is_some_and(|&(_, end)| end <= at) {
                next += 1;
            }
            let frames = match short.get(next) {
                Some(&(start, _)) if start <= at => 1,
                Some(&(start, _)) => left.min(longest).min(start - at),
                None => left.min(longest),
            };
            cut.push(InputBlock { frames, ..*step });
            (at, left) = (at + frames, left - frames);
        }
    }
    cut
}

/// A report is read at the end of a block, so long blocks hide one that comes too early: what the
/// node had left to play is over by then. Plays the `silence` in which the node reported again in
/// blocks of 1 frame, after sound that ends in the last frame of a block. Of a silence longer than
/// [`MOST_IN_SHORT_BLOCKS`] only the end is in short blocks, where the report is.
fn assert_no_block_length_hides_a_report<F: Float>(
    make: &mut impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    script: &[InputBlock],
    silence: usize,
) {
    // A shorter block reports no later than a longer one.
    let silence = silence + USUAL_BLOCK;
    let in_long = if silence > MOST_IN_SHORT_BLOCKS {
        silence - SHORT_AT_THE_END
    } else {
        0
    };
    let control = script
        .first()
        .map_or(Source::Silence, |step| step.controls[0]);
    // The sound is to be coming out still when it stops, so it is at least the latency long.
    let latency = declaration_of(make(), config).latency().get().get();
    let sound = SOUND_BEFORE_SHORT_BLOCKS + latency;
    let step = |frames, signal| InputBlock::new(frames, signal, control);
    let long = USUAL_BLOCK.min(max_block(config));
    let mut cut = vec![step(1, Source::Noise(0.5)); sound];
    cut.extend(vec![step(long, Source::Silence); in_long.div_ceil(long)]);
    cut.extend(vec![step(1, Source::Silence); silence - in_long]);
    let mut played = |pass| {
        let mut instance = make();
        instance.tweak = Box::new(|_| {});
        bits_of(instance, config, shape, &cut, pass).0
    };
    let honoured = played(Pass::HONOURING);
    assert_nothing_is_cut_off(&played(Pass::UNTOLD), &honoured, "in blocks of 1 frame, ");
}

/// What a node with no signal input gives does not move with the block length where it reports
/// idle.
///
/// It has no run in which it is never told of silence, so a report that clears a sound which has
/// not ended looks the same there as in the run that honours it. The two are told apart by the
/// block: a report is made at the end of a call, so a sound it cuts is cut where the call ends,
/// and a sound that ends by itself ends on the same frame in any blocks. Plays `script` in blocks
/// of its own, called every block, and then with the reports honoured, in blocks of 1 frame from
/// the start and around each report of the first run ([`short_around`]).
fn assert_no_report_cuts_a_sound<F: Float>(
    make: &mut impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    script: &[InputBlock],
) {
    let longest = max_block(config);
    let mut played = |cut: &[InputBlock], pass| {
        let mut instance = make();
        instance.tweak = Box::new(|_| {});
        stream_of(instance, config, shape, cut, pass)
    };
    let own: Vec<InputBlock> = script
        .iter()
        .flat_map(|step| {
            (0..step.frames).step_by(longest).map(|at| InputBlock {
                frames: longest.min(step.frames - at),
                ..*step
            })
        })
        .collect();
    let whole = played(&own, Pass::FLAGGED);
    // Of the run that honours nothing alone: an output that gives nothing where the reports are
    // honoured has lost its events to them.
    assert_outputs_emit(&whole.events, whole.driven.event_outputs);
    // Blocks of 1 frame end a call at every frame, so a cut made where a call ends moves. The
    // reports are honoured in them: a node that only goes quiet where it is skipped shows too.
    let cut = short_around(script, longest, &whole.reports);
    let cut = played(&cut, Pass::HONOURING);
    assert_same_events(
        &cut.events,
        &whole.events,
        "honouring the idle reports in blocks of 1 frame against the script's own blocks",
    );
    if let Some(at) = whole
        .planes
        .iter()
        .zip(&cut.planes)
        .position(|(&a, &b)| !is_same_sample(a, b))
    {
        broke!(
            "honouring the idle reports in blocks of 1 frame, output position {at}: the node gives {:e} where in the script's own blocks it gives {:e}: an idle report cuts a sound that has not ended, so the tail is too short",
            f64::from_bits(cut.planes[at]),
            f64::from_bits(whole.planes[at]),
        );
    }
}

/// Honouring the node's idle reports cuts nothing off and changes nothing.
///
/// The rig runs `script` with every input of exact zeros marked silent, and gives the node the
/// events of its event inputs. With [`honour_idle`](NodeRig::honour_idle) on it skips a block when
/// the node reported idle on its last call, every input is silent in this one and no event
/// arrives, and the skipped outputs are zeros, as in the renderer. The output must agree bit for
/// bit with that of a run that calls every block.
///
/// That agreement is blind to a tail that is too short: a node that reports while it still rings
/// clears its state in the call that reports, so the call is the same in both runs and the calls
/// after it are zeros in both. A node with signal inputs is therefore run once more, never told
/// that its signal is silent (see [`assert_nothing_is_cut_off`]), and where it reports, the silence
/// it reported in is played again in blocks of 1 frame (see
/// [`assert_no_block_length_hides_a_report`]). A node with no signal input has no such run, so its
/// script is played again in other blocks: see [`assert_no_report_cuts_a_sound`].
///
/// The summary says how many calls the honouring pass skipped, so a test of a node that is meant to
/// report idle asserts it did.
///
/// # Panics
///
/// When an output bit differs, the output is cut off, or an event input is given no event in the
/// script.
#[must_use]
pub(crate) fn idle_is_honest<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    script: &[InputBlock],
) -> IdleSummary {
    // A delay the caller named sounds on into the silence that long, and again for a repeat.
    let longest_delay = make().longest_delay;
    let script = &with_longer_silences(script, shape, 2 * longest_delay);
    let (honoured, skipped, driven) = bits_of(make(), config, shape, script, Pass::HONOURING);
    assert_events_reach(&driven.delivered);
    let (ignored, ..) = bits_of(make(), config, shape, script, Pass::FLAGGED);
    assert_same_bits(
        &honoured,
        &ignored,
        |a, b| format!("honouring the idle reports gives {a:e} where dropping them gives {b:e}"),
        "honouring the idle reports against dropping them",
    );
    assert_outputs_emit(&event_stream(&ignored), driven.event_outputs);
    if !driven.has_sounded && driven.has_outputs {
        assert_sounded(false, true, heard_after(&mut make, shape, config));
    }
    assert_no_event_follows_a_report(&ignored);
    if shape.signals > 0 {
        let (untold, ..) = bits_of(make(), config, shape, script, Pass::UNTOLD);
        assert_nothing_is_cut_off(&untold, &honoured, "");
        // What comes back after a rest may leave the node unfit for the next one, so the last
        // silence is judged too: both runs rest and clear alike until it.
        if let Some(from) = last_of_several_silences(script, shape) {
            let pass = Pass {
                untold_from: from,
                ..Pass::HONOURING
            };
            let (told_no_more, ..) = bits_of(make(), config, shape, script, pass);
            let frame: usize = script[..from].iter().map(|step| step.frames).sum();
            let after = |run: &[Given]| run.partition_point(|block| block.start < frame as u64);
            assert_nothing_is_cut_off(
                &told_no_more[after(&told_no_more)..],
                &honoured[after(&honoured)..],
                "",
            );
        }
    }
    let silence = silence_before_the_report(&honoured);
    if silence > 0 {
        if shape.signals > 0 {
            assert_no_block_length_hides_a_report(&mut make, shape, config, script, silence);
        } else {
            assert_no_report_cuts_a_sound(&mut make, shape, config, script);
        }
    }
    IdleSummary {
        blocks: script.len(),
        skipped,
    }
}

/// The floor a report is read against: `Idle::FLOOR` of `tutti-graph-idle` (120 dB down) with 20 dB
/// of margin, as an amplitude. A tail follows the design the controls aim at, so a control that
/// moves during the ring-out leaves the tail an estimate for the design it ends at, a few dB over
/// the floor; a report that comes before the ring-out is tens of dB over it.
const IDLE_FLOOR: f64 = 1e-5;

/// A control input that reads silence moves nothing: the node's output with its control inputs
/// marked silent is the output with the same zeros not marked, bit for bit.
///
/// The signals are noise in blocks of every length; `make`'s `tweak` may move the cells during the
/// script.
///
/// # Panics
///
/// When an output bit differs, or the node has no control input.
pub(crate) fn silent_control_equals_knob<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    require!(shape.controls > 0, "the node has no control input");
    let heard = heard_after(&mut make, shape, config);
    let mut script = heard.lead_blocks(max_block(config), Source::Silence);
    script.extend(standard_blocks(max_block(config), Source::Silence));
    let (marked, _, driven) = bits_of(make(), config, shape, &script, Pass::FLAGGED);
    let (unmarked, ..) = bits_of(make(), config, shape, &script, Pass::UNFLAGGED);
    assert_same_bits(
        &marked,
        &unmarked,
        |a, b| {
            format!(
                "a silent control input gives {a:e}, the same zeros not marked silent give {b:e}"
            )
        },
        "a silent control input against the same zeros not marked silent",
    );
    assert_outputs_emit(&event_stream(&marked), driven.event_outputs);
    assert_sounded(driven.has_sounded, driven.has_outputs, heard);
}

/// The same stream gives the same output however it is cut into blocks.
///
/// The signals and control inputs are functions of the frame, so the script of every block length
/// from one frame to the largest block feeds the node the same samples. The output of each cut,
/// laid end to end, must equal the output of the longest cut bit for bit, with the control inputs
/// silent (marked and not) and with noise on them. The cells stay where the constructor put them:
/// `make`'s `tweak` is not called, because a cell written between blocks moves the stream at a
/// block, and where the blocks end is the cut. A tweak at a frame ([`Instance::with_tweak_at`])
/// lands at that frame in every cut, so it is called. The events of the event inputs stay at their
/// frames, and every event input is given one in the frames played: 9600 past what the node takes
/// to be heard.
///
/// # Panics
///
/// When an output bit differs, an event input is given no event in the frames played, or the node
/// panics.
pub(crate) fn output_does_not_depend_on_the_cut<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    // Long enough for what comes back after the first sound to be compared too.
    let heard = heard_after(&mut make, shape, config);
    let frames = 9_600 + heard.lead;
    let longest = max_block(config).min(frames);
    let cuts = [1, 7, 16, 17, 64].map(|cut| cut.min(longest));
    let (mut has_sounded, mut has_outputs) = (false, false);
    // The planes of the audio outputs, as port and channel, and whether each has sounded.
    let planes: Vec<(usize, usize)> = declaration_of(make(), config)
        .audio_outputs()
        .iter()
        .enumerate()
        .flat_map(|(port, (_, map))| (0..map.channels().count()).map(move |at| (port, at)))
        .collect();
    let silent = make().silent_outputs;
    for &(port, channel, reason) in &silent {
        require!(
            planes.contains(&(port, channel)),
            "the case names channel {channel} of audio output {port} as silent ({reason}), and the node declares no such plane",
        );
    }
    let mut sounds = vec![false; planes.len()];
    for control in [Source::Silence, Source::Noise(0.25)] {
        for pass in BOTH {
            let mut stream = |cut: usize| {
                let mut script =
                    vec![InputBlock::new(cut, Source::Noise(0.5), control); frames / cut];
                if !frames.is_multiple_of(cut) {
                    script.push(InputBlock::new(frames % cut, Source::Noise(0.5), control));
                }
                let mut instance = make();
                instance.tweak = Box::new(|_| {});
                let Stream {
                    planes,
                    events,
                    driven,
                    ..
                } = stream_of(instance, config, shape, &script, pass);
                assert_outputs_emit(&events, driven.event_outputs);
                has_sounded |= driven.has_sounded;
                has_outputs |= driven.has_outputs;
                // Each plane is `frames` long, one after the other.
                for (sounds, plane) in sounds.iter_mut().zip(planes.chunks(frames)) {
                    *sounds |= plane.iter().any(|&y| f64::from_bits(y) != 0.0);
                }
                (planes, events)
            };
            let (whole, whole_events) = stream(longest);
            for cut in cuts {
                let (cut_stream, cut_events) = stream(cut);
                assert_same_events(
                    &cut_events,
                    &whole_events,
                    &format!(
                        "control {control:?}, {}: cut into blocks of {cut} frames against blocks of {longest}",
                        marking(pass)
                    ),
                );
                if let Some(at) = whole
                    .iter()
                    .zip(&cut_stream)
                    .position(|(&a, &b)| !is_same_sample(a, b))
                {
                    broke!(
                        "control {control:?}, {}: cut into blocks of {cut} frames the output differs from blocks of {longest} at position {at}: {:e} against {:e}",
                        marking(pass),
                        f64::from_bits(cut_stream[at]),
                        f64::from_bits(whole[at]),
                    );
                }
            }
        }
    }
    assert_sounded(has_sounded, has_outputs, heard);
    for (&(port, channel), sounds) in planes.iter().zip(sounds) {
        let named = silent.iter().find(|&&(p, c, _)| (p, c) == (port, channel));
        if let Some((_, _, reason)) = named {
            require!(
                !sounds,
                "channel {channel} of audio output {port} is said to be silent ({reason}), and it sounds",
            );
        } else {
            require!(
                sounds,
                "channel {channel} of audio output {port} is exact zeros in all the check plays, where the node's other planes are not. Give the case a sound that reaches it (`with_sound`), or say why it is silent (`Instance::with_silent_output`)",
            );
        }
    }
}

/// The frames the node of [`first_call_equals_silence_before`] is read over from its first call.
const FRAMES_AFTER_FIRST_CALL: usize = 16_384;

/// A node first called at graph output frame `first` plays the bits of the same node called from
/// frame 0 with silence on every input up to `first`: what it counts in frames (the phase of an
/// oscillator, a grid of its own) is the graph's, wherever it was added.
///
/// Both runs then read the same 16384 frames: noise on the signals, with the control inputs silent
/// and with noise on them, and the events of the event inputs from frame `first` on (neither side
/// is given an earlier one, as the inputs are silent up to `first`). Neither calls `make`'s `tweak`
/// by the block, because the two scripts cut the stream before `first` differently; no cell moves.
///
/// A node whose output depends on when it was added does not pass this check, and a test of its
/// crate says why: a generator that reads no frame count (its phase counts the frames it has
/// sounded, or its stream starts when it is prepared).
///
/// # Panics
///
/// When an output bit differs, the output is all zeros or an event input is given no event in the
/// frames read (the check would compare nothing), or the node panics.
pub(crate) fn first_call_equals_silence_before<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    first: u64,
) {
    let longest = max_block(config);
    let heard = heard_after(&mut make, shape, config);
    for control in [Source::Silence, Source::Noise(0.25)] {
        let step = |frames| InputBlock::new(frames, Source::Noise(0.5), control);
        let mut read = vec![step(17.min(longest)), step(1)];
        let mut left = FRAMES_AFTER_FIRST_CALL + heard.lead;
        while left > 0 {
            read.push(step(longest.min(left)));
            left -= longest.min(left);
        }
        let silence = |frames| InputBlock::new(frames, Source::Silence, Source::Silence);
        let whole = usize::try_from(first).expect("the first frame fits a usize");
        let mut from_0 = vec![silence(longest); whole / longest];
        if !whole.is_multiple_of(longest) {
            from_0.push(silence(whole % longest));
        }
        let before = from_0.len();
        from_0.extend_from_slice(&read);
        let mut bits = |script: &[InputBlock], first_frame| {
            let mut instance = make();
            instance.tweak = Box::new(|_| {});
            instance.drop_events_before(first);
            let mut blocks = Vec::new();
            let driven = through_rig(
                instance,
                config,
                shape,
                script,
                Pass::FLAGGED,
                first_frame,
                |_, start, rig, wiring| blocks.push(given(rig, wiring, start)),
            );
            (blocks, driven)
        };
        let called_before = bits(&from_0, 0).0.split_off(before);
        let (added, driven) = bits(&read, first);
        assert_events_reach(&driven.delivered);
        require_that!(
            added.iter().any(|block| {
                !block.events.is_empty() || block.audio.iter().any(|&y| f64::from_bits(y) != 0.0)
            }),
            "control {control:?}: the node first called at frame {first} played nothing",
        );
        assert_same_bits(
            &added,
            &called_before,
            |a, b| {
                format!(
                    "control {control:?}: first called at frame {first} the node gives {a:e}, driven from frame 0 it gives {b:e}"
                )
            },
            &format!(
                "control {control:?}: first called at frame {first} against driven from frame 0"
            ),
        );
        assert_outputs_emit(&event_stream(&added), driven.event_outputs);
    }
}

/// The `f32` and the `f64` node play the same stream to within `bound`.
///
/// The script is the standard one with noise on the signals and the control inputs silent, so
/// every output sample of the narrow node must be within `bound` of the wide node's, in absolute
/// terms.
///
/// # Panics
///
/// When a sample differs by more than `bound`, or a node panics.
pub(crate) fn f32_agrees_with_f64(
    mut narrow: impl FnMut() -> Instance<f32>,
    wide: impl FnMut() -> Instance<f64>,
    shape: Shape,
    config: RenderConfig,
    bound: f64,
) {
    let heard = heard_after(&mut narrow, shape, config);
    let mut script = heard.lead_blocks(max_block(config), Source::Silence);
    script.extend(standard_blocks(max_block(config), Source::Silence));
    widths_agree(narrow, wide, shape, config, &script, heard, bound);
}

/// The first `frames` frames of a node's output are within `bound` of each other at `f32` and at
/// `f64`: [`f32_agrees_with_f64`] over a stated horizon, for a node whose two widths part for good,
/// as the orbits of a chaotic system do by the factor of its Lyapunov exponent each step.
///
/// The frames are played in three blocks, of a quarter, another quarter and the rest.
///
/// # Panics
///
/// As [`f32_agrees_with_f64`], and when `frames` is under 4 or longer than the longest block.
pub(crate) fn f32_agrees_with_f64_over(
    mut narrow: impl FnMut() -> Instance<f32>,
    wide: impl FnMut() -> Instance<f64>,
    shape: Shape,
    config: RenderConfig,
    frames: usize,
    bound: f64,
) {
    require_setup!(
        (4..=max_block(config)).contains(&frames),
        "a horizon of {frames} frames is not from 4 to the longest block"
    );
    let script = [frames / 4, frames / 4, frames - 2 * (frames / 4)]
        .map(|frames| InputBlock::new(frames, Source::Noise(0.5), Source::Silence));
    let heard = heard_after(&mut narrow, shape, config);
    widths_agree(narrow, wide, shape, config, &script, heard, bound);
}

/// Plays `script` at both widths and compares the outputs.
fn widths_agree(
    mut narrow: impl FnMut() -> Instance<f32>,
    mut wide: impl FnMut() -> Instance<f64>,
    shape: Shape,
    config: RenderConfig,
    script: &[InputBlock],
    heard: Heard,
    bound: f64,
) {
    let (narrow, _, driven) = bits_of(narrow(), config, shape, script, Pass::FLAGGED);
    let (wide, ..) = bits_of(wide(), config, shape, script, Pass::FLAGGED);
    assert_outputs_emit(&event_stream(&wide), driven.event_outputs);
    assert_sounded(driven.has_sounded, driven.has_outputs, heard);
    for (block, (a, b)) in narrow.iter().zip(&wide).enumerate() {
        assert_same_events(
            &a.events,
            &b.events,
            &format!("block {block}: f32 against f64"),
        );
        for (at, (&a, &b)) in a.audio.iter().zip(&b.audio).enumerate() {
            let (a, b) = (f64::from_bits(a), f64::from_bits(b));
            require!(
                (a - b).abs() <= bound,
                "block {block}, output sample {at}: f32 gives {a:e}, f64 gives {b:e}, further apart than {bound:e}",
            );
        }
    }
}

/// `process` allocates and frees nothing.
///
/// Plays the standard blocks, and fails at a call that allocates or frees.
pub(crate) fn process_does_not_allocate<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    let guarded = |pass: Pass| Pass {
        no_alloc: true,
        ..pass
    };
    // What the node does once it sounds is played too, but a node that never sounds is checked
    // over its silent path: this check compares nothing.
    let heard = heard_after(&mut make, shape, config);
    for control in [Source::Silence, Source::Noise(0.25)] {
        let mut script = heard.lead_blocks(max_block(config), control);
        script.extend(standard_blocks(max_block(config), control));
        for pass in BOTH {
            let (_, _, driven) = bits_of(make(), config, shape, &script, guarded(pass));
            assert_events_reach(&driven.delivered);
        }
    }
    through_rig(
        make(),
        config,
        shape,
        &quiet_between_sound(max_block(config).min(64)),
        guarded(Pass::HONOURING),
        0,
        |_, _, _, _| {},
    );
}

/// The frames [`events_stay_within_the_declared_rate`] plays.
const FRAMES_OF_THE_RATE_CHECK: usize = 16_384;

/// The most of `frames`, which are sorted, inside any stretch of `window` frames.
fn densest(frames: &[u64], window: u64) -> u64 {
    let mut first = 0;
    let mut most = 0;
    for (last, &frame) in frames.iter().enumerate() {
        while frame - frames[first] >= window {
            first += 1;
        }
        most = most.max((last - first + 1) as u64);
    }
    most
}

/// No event output goes past the rate the node declares for it, and none of its events is refused.
///
/// A rate is a count of events in any window of the largest block. The rig gives an event input
/// the rate of one event a frame, so an output rate that follows the inputs is far above what a
/// case sends, and a node that gives more events per event than it declares is refused nothing
/// there. A graph is not so generous: the rate of an input is its source's. So each event output is
/// read against the rate the graph would compute were every input's rate exactly what the case
/// sends it: the most events the case's events have in one window. A rate that is fixed is its own
/// figure, and a push past it is refused and counted by the rig, which fails the check too.
///
/// The events of the case are played over 16384 frames, in blocks of 1, 16 and the largest block,
/// with noise on the signal inputs and the control inputs silent and with noise on them.
///
/// # Panics
///
/// When an event is refused, a window holds more events than the computed rate, the node has no
/// event output, an event input or output carries no event, or the node panics.
pub(crate) fn events_stay_within_the_declared_rate<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) {
    let longest = max_block(config);
    let window = longest as u64;
    for cut in [1, 16.min(longest), longest] {
        for control in [Source::Silence, Source::Noise(0.25)] {
            let step = |frames| InputBlock::new(frames, Source::Noise(0.5), control);
            let mut script = vec![step(cut); FRAMES_OF_THE_RATE_CHECK / cut];
            if !FRAMES_OF_THE_RATE_CHECK.is_multiple_of(cut) {
                script.push(step(FRAMES_OF_THE_RATE_CHECK % cut));
            }
            let mut instance = make();
            let declared = NodeRig::<F>::prepare(&mut instance.node, config)
                .expect("the node prepares for the config")
                .declaration()
                .clone();
            let outputs: Vec<EventSource> = declared
                .event_outputs()
                .iter()
                .map(|(port, _)| EventSource::Output(port))
                .chain(
                    declared
                        .event_in_places()
                        .iter()
                        .map(|(port, _)| EventSource::InPlace(port)),
                )
                .collect();
            require!(!outputs.is_empty(), "the node has no event output");
            let mut blocks = Vec::new();
            let apart = declared.event_inputs().len();
            // A node of its own: the one above is prepared.
            let driven = through_rig(
                make(),
                config,
                shape,
                &script,
                Pass::FLAGGED,
                0,
                |block, start, rig, wiring| {
                    require_eq!(
                        rig.refused_events(),
                        0,
                        "block {block} of blocks of {cut} frames: an event was refused past the declared rate",
                    );
                    blocks.push(given(rig, wiring, start));
                },
            );
            assert_events_reach(&driven.delivered);
            let sent: Vec<u64> = driven
                .given_frames
                .iter()
                .map(|frames| densest(frames, window))
                .collect();
            let events = event_stream(&blocks);
            assert_outputs_emit(&events, driven.event_outputs);
            for (position, &source) in outputs.iter().enumerate() {
                let rate = declared
                    .event_rate(source, |sink| match sink {
                        EventSink::Input(input) => Rate::new(sent[input.position()]),
                        EventSink::InPlace(port) => Rate::new(sent[apart + port.position()]),
                    })
                    .expect("the port is the declaration's");
                let frames: Vec<u64> = events
                    .iter()
                    .filter(|event| event.port == position)
                    .map(|event| event.frame)
                    .collect();
                let most = densest(&frames, window);
                require!(
                    most <= rate.get(),
                    "event output {position} gives {most} events in {window} frames, its declared rate is {} where its inputs have the rate of the events they are sent",
                    rate.get(),
                );
            }
        }
    }
}

/// Sound, a long silence (the control inputs silent too), sound again.
fn quiet_between_sound(block: usize) -> Vec<InputBlock> {
    let step = |signal| InputBlock::new(block, signal, Source::Silence);
    let mut script = vec![step(Source::Noise(0.5)); 3];
    script.extend(vec![step(Source::Silence); 120]);
    script.extend(vec![step(Source::Noise(0.5)); 3]);
    script
}
