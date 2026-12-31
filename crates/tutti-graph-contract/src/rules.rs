//! One function for each rule, which [`check_node`](crate::check_node) runs.

use crate::check::{self, IdleSummary};
use crate::failure::{Check, Failure, run};
use crate::latency::LatencyBy;
use crate::release::{self, Release, Released};
use crate::script::{InputBlock, Instance, Shape};
use crate::sink;
use tutti_buffers::Float;
use tutti_graph_node::{Node, RenderConfig};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

pub use crate::check::{Change, Gap};

/// Every frame of every output is written, on every call.
///
/// A node that fails this skips samples, or adds to what an output holds. The graph gives it an
/// output of silence in a release build and of NaN in a debug build; a check gives it NaN.
///
/// # Examples
///
/// ```
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// use tutti_graph_contract::{Instance, Shape, writes_every_output_sample};
/// use tutti_graph_node::RenderConfig;
///
/// let gain = || Instance::<f32>::new(Gain(0.5));
/// let shape = Shape::new(1, 0);
/// writes_every_output_sample(gain, shape, RenderConfig::default())?;
/// # Ok::<(), tutti_graph_contract::Failure>(())
/// ```
///
/// # Errors
///
/// [`Failure::Broke`] when the node does that or panics. [`Failure::NothingExercised`] when it was
/// not heard in the time a check plays, or was given no event.
pub fn writes_every_output_sample<F: Float>(
    make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) -> Result<(), Failure> {
    run(Check::Outputs, || {
        check::writes_every_output_sample(make, shape, config)
    })
}

/// `process` allocates and frees nothing.
///
/// A node that fails this grows a `Vec`, builds a `String` or drops an owned value on the audio
/// thread. The test binary installs [`Counting`](crate::Counting) as its global allocator.
///
/// # Examples
///
/// ```
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// use tutti_graph_contract::{Counting, Instance, Shape, process_does_not_allocate};
/// use tutti_graph_node::RenderConfig;
///
/// #[global_allocator]
/// static ALLOCATOR: Counting = Counting;
///
/// # fn main() -> Result<(), tutti_graph_contract::Failure> {
/// let gain = || Instance::<f32>::new(Gain(0.5));
/// let shape = Shape::new(1, 0);
/// process_does_not_allocate(gain, shape, RenderConfig::default())?;
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// [`Failure::Broke`] when the node does that or panics.
/// [`Failure::NothingExercised`] when an event given to it reached no event input. A node that
/// never sounds passes: what it does in silence is what there is to check.
pub fn process_does_not_allocate<F: Float>(
    make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) -> Result<(), Failure> {
    if !crate::alloc::is_installed() {
        return Err(Failure::AllocatorNotInstalled);
    }
    run(Check::Allocation, || {
        check::process_does_not_allocate(make, shape, config);
    })
}

/// Skipping the node while it reports idle cuts nothing off and changes nothing.
///
/// A node that fails this reports idle while it still has sound to give, so the end of it is lost,
/// or it comes back from a skip wrong. A test of a node that is meant to rest asserts that
/// [`skipped`](IdleSummary::skipped) is not zero;
/// [`sound_between_silences`](crate::sound_between_silences) builds blocks that let it.
///
/// The node is skipped as the renderer skips it, and its output compared with that of the node
/// called every block. A node with signal inputs is also compared with the node when it is never
/// told that its signal is silent: its signal inputs get 1e-20 in place of zero, unmarked. A node
/// may clear what it holds as it reports, so only this shows a sound lost that way. Where such a
/// node reports, its silence is played again in blocks of 1 and of 8 frames: a report is read at
/// the end of a block, and a long one hides a report that comes while the node still has its
/// latency or its tail left to play. A node with no signal input is played again in blocks of 1
/// frame with its reports honoured: a sound that an idle report cuts is cut where the call ends, so
/// it differs from the one in longer blocks.
///
/// Where the case gives [`Instance::with_longest_delay`], each silence of the script is
/// lengthened by twice that. The crate's documentation lists what this does not check.
///
/// # Examples
///
/// ```
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// use tutti_graph_contract::{Instance, Shape, idle_is_honest};
/// use tutti_graph_node::RenderConfig;
///
/// use tutti_graph_contract::sound_between_silences;
///
/// let blocks = sound_between_silences(64, 120);
/// let gain = || Instance::<f32>::new(Gain(0.5));
/// let shape = Shape::new(1, 0);
/// let summary = idle_is_honest(gain, shape, RenderConfig::default(), &blocks)?;
/// assert_eq!(summary.skipped, 0); // a gain reports nothing, so it is never skipped
/// # Ok::<(), tutti_graph_contract::Failure>(())
/// ```
///
/// # Errors
///
/// [`Failure::Broke`] when the node does that or panics. [`Failure::NothingExercised`] when it was
/// not heard in the time a check plays, or gave no reading.
pub fn idle_is_honest<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    blocks: &[InputBlock],
) -> Result<IdleSummary, Failure> {
    if make().readings.is_some() {
        return run(Check::Idle, || {
            sink::idle_reports_keep_the_readings(make, shape, config, blocks)
        });
    }
    run(Check::Idle, || {
        check::idle_is_honest(make, shape, config, blocks)
    })
}

/// A knob or setting changed while the node is skipped wakes it and is heard at once.
///
/// A node that fails this sleeps through the change: its `wakes` misses a value it reads. The
/// output from the change on must be within `bound` of that of a node called all along, the
/// largest difference of two samples; 0 asks for the same bits.
///
/// The change is also made in a call of 1, of 4 and of 16 frames to a node at rest, the sound
/// coming 256 frames later: a node that reads its cells at every 16th frame has a short call with
/// no such frame, and must not report idle while a value it has read is still to be taken:
/// `Idle::set_ramping(true)` or `Idle::rest(false, ..)` sees to that, and so does not reading the
/// cell in that call (`Control::peek` of `tutti-graph-controls` looks without reading).
///
/// # Examples
///
/// ```
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// use std::sync::atomic::Ordering;
/// use tutti_graph_contract::{Change, Gap, Instance, Shape, change_while_skipped_is_heard};
/// use tutti_graph_node::RenderConfig;
///
/// // The gate, and what turns its knob down.
/// let gate = || {
///     let (gate, level) = Gate::new();
///     let turn = move || level.store(0.25_f32.to_bits(), Ordering::Relaxed);
///     (Instance::<f32>::new(gate), turn)
/// };
/// let shape = Shape::new(1, 0);
/// change_while_skipped_is_heard(gate, shape, RenderConfig::default(), Gap::new(120), 0.0)?;
/// # Ok::<(), tutti_graph_contract::Failure>(())
/// ```
///
/// # Errors
///
/// [`Failure::Broke`] when the node does that or panics.
/// [`Failure::NothingExercised`] when it is never skipped, or the change is not heard.
pub fn change_while_skipped_is_heard<F: Float, W: FnOnce() + 'static>(
    make: impl FnMut() -> (Instance<F>, W),
    shape: Shape,
    config: RenderConfig,
    gap: Gap,
    bound: f64,
) -> Result<(), Failure> {
    run(Check::Wakes, || {
        check::change_while_skipped_is_heard(make, shape, config, gap, bound);
    })
}

/// Every knob and setting of a node wakes it, each changed alone while it is skipped.
///
/// As [`change_while_skipped_is_heard`], once for each [`Change`]. `make` gives one for each
/// control input of `shape` and one for each of the `settings`, the values with no control input,
/// so that a knob a node gains is not forgotten: the count fails.
///
/// Each change is also made in calls of 1, 4 and 16 frames, as there.
///
/// The events a case gives ([`Instance::with_events`]) are given again from the frame the sound
/// returns at, unless the case has events from there on.
///
/// Each change has to be heard: the node written and the node not written differ. The check
/// listens for as long as `gap` has the sound after the silence, and where that is not enough,
/// for three times the node's latency, twice its longest delay
/// ([`Instance::with_longest_delay`]) and a second, the sound stopping for the middle third. A
/// change that acts on nothing the check plays says so with [`Change::cannot_be_heard`].
///
/// # Examples
///
/// ```
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// use std::sync::atomic::Ordering;
/// use tutti_graph_contract::{Change, Gap, Instance, Shape, every_change_wakes};
/// use tutti_graph_node::RenderConfig;
///
/// // The gate, and what turns its knob down.
/// let gate = || {
///     let (gate, level) = Gate::new();
///     let turn = move || level.store(0.25_f32.to_bits(), Ordering::Relaxed);
///     (Instance::<f32>::new(gate), vec![Change::new("level", turn)])
/// };
/// let shape = Shape::new(1, 0);
/// // One knob that is no control input.
/// every_change_wakes(gate, shape, 1, RenderConfig::default(), Gap::new(320), 0.0)?;
/// # Ok::<(), tutti_graph_contract::Failure>(())
/// ```
///
/// # Errors
///
/// [`Failure::Broke`] when the node does that or panics, or a change is not heard, or one said not
/// to be is. [`Failure::NothingExercised`] when the node is never skipped.
pub fn every_change_wakes<F: Float>(
    make: impl FnMut() -> (Instance<F>, Vec<Change>),
    shape: Shape,
    settings: usize,
    config: RenderConfig,
    gap: Gap,
    bound: f64,
) -> Result<(), Failure> {
    run(Check::Wakes, || {
        check::every_change_wakes(make, shape, settings, config, gap, bound);
    })
}

/// An event that arrives while the node is skipped wakes it and acts from its own frame.
///
/// A node that fails this acts early, late or not at all after a rest. `event` is given to the
/// event input at `port`, a position among the event inputs, and `bound` is the largest
/// difference of two samples from a node called all along.
///
/// # Examples
///
/// ```
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// # use tutti_ump::Ump;
/// use tutti_graph_contract::{Gap, Instance, Shape, event_while_skipped_is_heard};
/// use tutti_graph_node::RenderConfig;
///
/// let gate = || Instance::<f32>::new(Gate::new().0);
/// let note_on = Ump::masked([0x4090_3C00, 0xC000_0000, 0, 0]);
/// let shape = Shape::new(1, 0);
/// let config = RenderConfig::default();
/// event_while_skipped_is_heard(gate, 0, note_on, shape, config, Gap::new(120), 0.0)?;
/// # Ok::<(), tutti_graph_contract::Failure>(())
/// ```
///
/// # Errors
///
/// [`Failure::Broke`] when the node does that or panics.
/// [`Failure::NothingExercised`] when it is never skipped, or the event is not heard.
pub fn event_while_skipped_is_heard<F: Float>(
    make: impl FnMut() -> Instance<F>,
    port: usize,
    event: Ump,
    shape: Shape,
    config: RenderConfig,
    gap: Gap,
    bound: f64,
) -> Result<(), Failure> {
    run(Check::Idle, || {
        check::event_while_skipped_is_heard(make, port, event, shape, config, gap, bound);
    })
}

/// A NaN or an infinity in the input does not stay in the node.
///
/// A node that fails this keeps the bad value in a filter, a delay line or a held level, and is
/// NaN, silent or stuck from then on. It may pass the value on for as long as its latency. When
/// sound comes back it must sound as it does where zeros stood in place of the bad value: at
/// that level within 12 dB, and moving as that does.
///
/// # Examples
///
/// ```
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// use tutti_graph_contract::{Instance, Shape, non_finite_input_does_not_latch};
/// use tutti_graph_node::RenderConfig;
///
/// let gain = || Instance::<f32>::new(Gain(0.5));
/// let shape = Shape::new(1, 0);
/// non_finite_input_does_not_latch(gain, shape, RenderConfig::default())?;
/// # Ok::<(), tutti_graph_contract::Failure>(())
/// ```
///
/// # Errors
///
/// [`Failure::Broke`] when the node does that or panics. [`Failure::NothingExercised`] when it was
/// not heard in the time a check plays, was given no event, or gave no reading.
pub fn non_finite_input_does_not_latch<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) -> Result<(), Failure> {
    let is_sink = make().readings.map(|readings| readings.over);
    run(Check::NonFinite, || match is_sink {
        Some(over) => sink::non_finite_input_leaves_readings_finite(make, shape, config, over),
        None => check::non_finite_input_does_not_latch(make, shape, config),
    })
}

/// The node delays by the latency it declares.
///
/// A node that fails this states one figure and delays by another, so it sounds early or late
/// beside the rest of the graph. [`LatencyBy`] says how the delay of this node can be read.
///
/// # Examples
///
/// ```
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// use tutti_graph_contract::{Instance, Shape, latency_is_as_declared};
/// use tutti_graph_node::RenderConfig;
///
/// use tutti_graph_contract::LatencyBy;
///
/// let gain = || Instance::<f32>::new(Gain(0.5));
/// let shape = Shape::new(1, 0);
/// latency_is_as_declared(gain, shape, RenderConfig::default(), LatencyBy::Onset)?;
/// # Ok::<(), tutti_graph_contract::Failure>(())
/// ```
///
/// # Errors
///
/// [`Failure::Broke`] when the node does that or panics.
/// [`Failure::NothingExercised`] when it was given no event.
pub fn latency_is_as_declared<F: Float>(
    make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    by: LatencyBy,
) -> Result<(), Failure> {
    // A note of the crate's own would be part of the response the delay is read from.
    let mut build = make;
    let make = move || {
        let mut instance = build();
        instance.is_without_crate_notes = true;
        instance
    };
    run(Check::Latency, || match by {
        LatencyBy::Onset => check::impulse_arrives_at_latency(make, shape, config),
        LatencyBy::Centre => check::impulse_is_centred_on_latency(make, shape, config),
        LatencyBy::CentreOfOutput(output) => {
            check::impulse_on_output_is_centred_on_latency(make, shape, config, output);
        }
        LatencyBy::GroupDelay => check::fundamental_group_delay_is_latency(make, shape, config),
        LatencyBy::NotRead(_) => {}
    })
}

/// Blocks of any length give the same bits.
///
/// How long a block is belongs to the device, not to the sound. A node that fails this moves a
/// control, or counts time, by the block instead of by the frame. A sink's readings are held to
/// the same.
///
/// # Examples
///
/// ```
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// use tutti_graph_contract::{Instance, Shape, output_does_not_depend_on_the_cut};
/// use tutti_graph_node::RenderConfig;
///
/// let gain = || Instance::<f32>::new(Gain(0.5));
/// let shape = Shape::new(1, 0);
/// output_does_not_depend_on_the_cut(gain, shape, RenderConfig::default())?;
/// # Ok::<(), tutti_graph_contract::Failure>(())
/// ```
///
/// # Errors
///
/// [`Failure::Broke`] when the node does that or panics. [`Failure::NothingExercised`] when it was
/// not heard in the time a check plays, or gave no reading.
pub fn output_does_not_depend_on_the_cut<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) -> Result<(), Failure> {
    let is_sink = make()
        .readings
        .map(|readings| (readings.over, readings.cut_every));
    run(Check::Cut, || match is_sink {
        Some((over, every)) => {
            sink::readings_do_not_depend_on_the_cut(make, shape, config, over, every);
        }
        None => check::output_does_not_depend_on_the_cut(make, shape, config),
    })
}

/// A node that joins a playing graph begins settled, as if it had heard silence until then.
///
/// A node that fails this has a ramp, a gain or a phase that starts at its first call. `first`
/// is the graph frame it is added at.
///
/// Half of the check plays noise on the control inputs from `first` on. A node may read a control
/// input only every so many frames, on a grid counted from frame 0. A node first called between
/// two points of that grid has no earlier value, so it takes the one at its first frame. The node
/// called from frame 0 still has the value of the last point, before the noise began. The two then
/// differ until the next point. That difference is accepted: give a `first` on the grid, a
/// multiple of its step, so that only the rest of the node is compared.
///
/// A node may begin something of its own when it joins, such as a phase or a random stream, or
/// say where a running song is. The rule does not ask it to hide that. Such a node is not checked
/// here, and [`NodeCheck::leave_out`](crate::NodeCheck::leave_out) records why. An upward
/// compressor is one: it lifts what is quiet, and it begins at no lift rather than at the lift of
/// silence, so that a loud start is not played far over full scale.
/// `.leave_out(Check::FirstCall, "its gain begins at 0 dB, not at the lift of silence")`.
///
/// # Examples
///
/// ```
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// use tutti_graph_contract::{Instance, Shape, first_call_equals_silence_before};
/// use tutti_graph_node::RenderConfig;
///
/// use tutti_units::Frame;
///
/// let gain = || Instance::<f32>::new(Gain(0.5));
/// let shape = Shape::new(1, 0);
/// first_call_equals_silence_before(gain, shape, RenderConfig::default(), Frame::new(48_000))?;
/// # Ok::<(), tutti_graph_contract::Failure>(())
/// ```
///
/// # Errors
///
/// [`Failure::Broke`] when the node does that or panics.
/// [`Failure::NothingExercised`] when it played nothing, or was given no event.
pub fn first_call_equals_silence_before<F: Float>(
    make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    first: Frame,
) -> Result<(), Failure> {
    run(Check::FirstCall, || {
        check::first_call_equals_silence_before(make, shape, config, first.get());
    })
}

/// A control input that reads silence moves nothing.
///
/// A node that fails this reads the zeros of an unused control input as a value, in place of its
/// knob.
///
/// # Examples
///
/// A check of a node with a control input, such as a gain with a level input, looks the same:
/// see [`writes_every_output_sample`] for one of a node without.
///
/// ```no_run
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// use tutti_graph_contract::{Instance, Shape, silent_control_equals_knob};
/// use tutti_graph_node::RenderConfig;
///
/// // A node whose one signal input is followed by one control input.
/// let node = || Instance::<f32>::new(Gain(0.5));
/// let shape = Shape::new(0, 1);
/// silent_control_equals_knob(node, shape, RenderConfig::default())?;
/// # Ok::<(), tutti_graph_contract::Failure>(())
/// ```
///
/// # Errors
///
/// [`Failure::Broke`] when the node does that or panics. [`Failure::NothingExercised`] when it was
/// not heard in the time a check plays, or was given no event.
pub fn silent_control_equals_knob<F: Float>(
    make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) -> Result<(), Failure> {
    run(Check::SilentControl, || {
        check::silent_control_equals_knob(make, shape, config)
    })
}

/// Every control input a node declares is read: held at one value and at another, it gives output,
/// samples or events, that differs. The values are 0.25, -0.5, 1 and -1.
///
/// A node that fails this takes a wire to an input and does nothing with it. The sound is loud,
/// then quiet, then silent, then loud, on every signal input, so that a threshold or a release is
/// asked. An input that the node reads only in some setting is heard with the knobs of the instance
/// `make` gives. One that no setting of the case can show is named with
/// [`Instance::with_unread_control_input`](crate::Instance::with_unread_control_input), and is then
/// refused if it moves anything.
///
/// # Examples
///
/// ```no_run
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// use tutti_graph_contract::{Instance, Shape, every_control_input_is_read};
/// use tutti_graph_node::RenderConfig;
///
/// // A node whose one signal input is followed by one control input.
/// let node = || Instance::<f32>::new(Gain(0.5));
/// let shape = Shape::new(0, 1);
/// every_control_input_is_read(node, shape, RenderConfig::default())?;
/// # Ok::<(), tutti_graph_contract::Failure>(())
/// ```
///
/// # Errors
///
/// [`Failure::Broke`] when the node does that or panics, or the case names an input the shape does
/// not have. [`Failure::NothingExercised`] when it has no control input, or gave nothing.
pub fn every_control_input_is_read<F: Float>(
    make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) -> Result<(), Failure> {
    run(Check::ControlsRead, || {
        check::every_control_input_is_read(make, shape, config);
    })
}

/// The `f32` and the `f64` node play the same stream to within `bound`.
///
/// This is a rule for a node built at both widths, and `bound` is its author's: the largest
/// difference of two samples, or of two readings of a sink. A node that fails it has another
/// design at one width, or too little precision.
///
/// `horizon` compares the first frames only, for a node whose widths part for good, as the orbits
/// of a chaotic system do. It is at least 4 frames and at most the largest block.
///
/// # Examples
///
/// ```
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// use tutti_graph_contract::{Instance, Shape, f32_agrees_with_f64};
/// use tutti_graph_node::RenderConfig;
/// # use tutti_buffers::ChannelMap;
/// # use tutti_graph_node::{AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext};
/// # use tutti_graph_node::{PrepareError, Processor};
/// # struct Twice;
/// # struct TwiceProcessor(AudioInput, AudioOutput);
/// # impl Node<f64> for Twice {
/// #     fn prepare(&mut self, _: &mut PrepareContext<'_>)
/// #         -> Result<(Declaration, Box<dyn Processor<f64>>), PrepareError> {
/// #         let mut ports = Declaration::new();
/// #         let input = ports.audio_input(ChannelMap::MONO);
/// #         let out = ports.audio_output(ChannelMap::MONO);
/// #         Ok((ports, Box::new(TwiceProcessor(input, out))))
/// #     }
/// # }
/// # impl Processor<f64> for TwiceProcessor {
/// #     fn process(&mut self, io: &mut Io<'_, '_, f64>) {
/// #         let mut block = io.audio_block(self.0, self.1);
/// #         let (input, mut out) = block.split();
/// #         for (y, x) in out.plane_mut(0).iter_mut().zip(input.plane(0)) {
/// #             *y = 0.5 * *x;
/// #         }
/// #     }
/// # }
///
/// // `Gain` is the `f32` node and `Twice` the same at `f64`.
/// let narrow = || Instance::<f32>::new(Gain(0.5));
/// let wide = || Instance::<f64>::new(Twice);
/// let shape = Shape::new(1, 0);
/// f32_agrees_with_f64(narrow, wide, shape, RenderConfig::default(), None, 1e-6)?;
/// # Ok::<(), tutti_graph_contract::Failure>(())
/// ```
///
/// # Errors
///
/// [`Failure::Broke`] when the node does that or panics. [`Failure::NothingExercised`] when it was
/// not heard in the time a check plays, or gave no reading.
pub fn f32_agrees_with_f64(
    mut narrow: impl FnMut() -> Instance<f32>,
    wide: impl FnMut() -> Instance<f64>,
    shape: Shape,
    config: RenderConfig,
    horizon: Option<Samples>,
    bound: f64,
) -> Result<(), Failure> {
    let is_sink = narrow().readings.is_some();
    run(Check::F32AndF64, || match horizon {
        _ if is_sink => {
            let blocks = sink::blocks_of_a_comparison(config);
            sink::f32_readings_agree_with_f64(narrow, wide, shape, config, &blocks, bound);
        }
        Some(frames) => {
            check::f32_agrees_with_f64_over(narrow, wide, shape, config, frames.get(), bound);
        }
        None => check::f32_agrees_with_f64(narrow, wide, shape, config, bound),
    })
}

/// A removed node, and a removed wire of its event output, get what ends what was started.
///
/// A node that fails this leaves notes hanging, or a receiver running. The node is wired to two
/// readers and played for `blocks` blocks of 512 frames; then one wire is removed, and two blocks
/// later the node. It has one event output and at most one event input: the check feeds no node of
/// two. While no note sounds, the node is played further before the removal, up to ten seconds at
/// 48 kHz, so that notes it delays are waited for.
///
/// # Examples
///
/// ```
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// # use tutti_graph_node::Node;
/// use tutti_graph_contract::{Counting, Release, removal_ends_what_it_started};
///
/// // It counts what the final call allocates.
/// #[global_allocator]
/// static ALLOCATOR: Counting = Counting;
///
/// # fn main() -> Result<(), tutti_graph_contract::Failure> {
/// // A gain sends nothing, so it has nothing to end and asks for no final call.
/// let gain = || -> Box<dyn Node<f32>> { Box::new(Gain(0.5)) };
/// removal_ends_what_it_started(gain, &Release::Nothing("a gain sends nothing"), 2)?;
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// [`Failure::Broke`] when the node does that or panics.
/// [`Failure::NothingExercised`] when no note sounds, or nothing was sent, before a removal.
/// [`Failure::AllocatorNotInstalled`] when the test binary did not install [`Counting`], which
/// counts what the final call allocates.
///
/// [`Counting`]: crate::Counting
pub fn removal_ends_what_it_started(
    make: impl Fn() -> Box<dyn Node<f32>>,
    release: &Release,
    blocks: usize,
) -> Result<Released, Failure> {
    if !crate::alloc::is_installed() {
        return Err(Failure::AllocatorNotInstalled);
    }
    run(Check::Release, || release::ends(make, release, blocks))
}

/// No event output goes past the rate the node declares for it.
///
/// A node that fails this gives more events than it declares, and a graph refuses them: they are
/// lost. A rate that follows the inputs is read against the events the node is given.
///
/// # Examples
///
/// ```no_run
/// # mod nodes {
/// #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
/// # }
/// # use nodes::*;
/// use tutti_graph_contract::{Instance, Shape, events_stay_within_the_declared_rate};
/// use tutti_graph_node::RenderConfig;
///
/// // For a node with an event output, such as an arpeggiator.
/// let node = || Instance::<f32>::new(Gate::new().0);
/// let shape = Shape::new(1, 0);
/// events_stay_within_the_declared_rate(node, shape, RenderConfig::default())?;
/// # Ok::<(), tutti_graph_contract::Failure>(())
/// ```
///
/// # Errors
///
/// [`Failure::Broke`] when the node does that or panics.
/// [`Failure::NothingExercised`] when an event input or output carries no event.
pub fn events_stay_within_the_declared_rate<F: Float>(
    make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
) -> Result<(), Failure> {
    run(Check::EventRate, || {
        check::events_stay_within_the_declared_rate(make, shape, config);
    })
}
