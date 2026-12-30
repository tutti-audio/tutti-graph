//! Checks that your sound generator or effect keeps the rules of a tutti audio graph.
//!
//! A *node* makes or changes sound in the graph. The graph relies on rules the compiler cannot
//! check, such as that every output sample is written and that nothing is allocated while sound
//! plays. A node that breaks one is heard: clicks, another sound leaking in, a note that hangs.
//! This crate runs your node the way a graph does, in a test, and says which rule it broke and
//! where.
//!
//! # Examples
//!
//! The test of a gain. [`check_node`] runs every check that applies to what the node declares:
//!
//! ```
//! # mod nodes {
//! #     include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/example_nodes.rs"));
//! # }
//! # use nodes::*;
//! use tutti_graph_contract::{Counting, Instance, LatencyBy, Shape, check_node};
//!
//! #[global_allocator]
//! static ALLOCATOR: Counting = Counting;
//!
//! # fn main() -> Result<(), tutti_graph_contract::Failure> {
//! let shape = Shape::new(1, 0);
//! check_node(shape, LatencyBy::Onset, || Instance::new(Gain(0.5))).run()?;
//! # Ok(())
//! # }
//! ```
//!
//! # What do I have to tell it?
//!
//! - How to build the node, with what a check should feed it: an [`Instance`].
//! - Which audio inputs carry sound and which are control inputs: a [`Shape`].
//! - How its delay can be read: a [`LatencyBy`].
//! - What must wake it: [`NodeCheck::changes`], one [`Change`] for each knob and setting.
//! - What it sends when removed: [`NodeCheck::releases`].
//! - Its `f64` form, if it has one: [`NodeCheck::agrees_with_f64`].
//!
//! # How much does a check play?
//!
//! As much as it takes to hear the node: sound until it gives a sample other than zero or an
//! event, up to its latency and ten seconds more, and then what the check compares. You give no
//! length. The ten seconds stand for a tail no node declares; where nothing else sounds, a delay
//! longer than that is reported as nothing exercised, with the frames that were played. The check
//! that `process` allocates nothing needs no sound: a node that stays silent is checked over that
//! path.
//!
//! A node that passes its input beside a delayed part, such as an echo, a chorus or a reverb, is
//! heard at once, and its delayed part is not waited for. Say how long it is with
//! [`Instance::with_longest_delay`]: each check then plays at least that much sound before what it
//! compares.
//! The check of idle lengthens each silence of its script by twice that in place of it.
//!
//! # What if my node has event inputs?
//!
//! An event input you give nothing gets a note in every stretch of sound a check plays: a MIDI
//! 2.0 Note On of note 60 and its Note Off. A synthesizer passes without further work, and
//! [`Report::with_crate_events`] says in which checks the notes were the crate's. A node that
//! needs other events takes them with [`Instance::with_events`], at frames from the start of a
//! check. A failure lists the events given near where it happened.
//!
//! # What if my node breaks a rule by design?
//!
//! Leave that check out and say why, with [`NodeCheck::leave_out`]. An oscillator that runs
//! from the moment it is added does not sound like one that ran from the start, so it leaves out
//! [`Check::FirstCall`].
//!
//! # The rules
//!
//! [`check_node`] runs each with a function you can also call on its own, to work on one
//! failure:
//!
//! | Rule | Function |
//! |---|---|
//! | every output sample is written | [`writes_every_output_sample`] |
//! | `process` allocates and frees nothing | [`process_does_not_allocate`] |
//! | a NaN or an infinity in the input does not stay | [`non_finite_input_does_not_latch`] |
//! | the declared latency is the real one | [`latency_is_as_declared`] |
//! | a silent control input moves nothing | [`silent_control_equals_knob`] |
//! | the output does not depend on how blocks are cut | [`output_does_not_depend_on_the_cut`] |
//! | a node that joins later begins settled | [`first_call_equals_silence_before`] |
//! | skipping an idle node changes nothing | [`idle_is_honest`], [`event_while_skipped_is_heard`] |
//! | a change wakes a skipped node | [`every_change_wakes`], [`change_while_skipped_is_heard`] |
//! | the `f32` and the `f64` node agree | [`f32_agrees_with_f64`] |
//! | no event output exceeds its declared rate | [`events_stay_within_the_declared_rate`] |
//! | a removed node ends what it started | [`removal_ends_what_it_started`] |
//!
//! # What does it not check?
//!
//! - Locks, waits, logging and printing in `process`.
//! - A node with no signal input that cuts its own sound as it reports idle, clearing what it
//!   holds: there is no run of it that is never told of silence.
//! - A node that takes a sample of 1e-20 for silence, by a threshold of its own, and clears what
//!   it holds as it reports: the node never told of silence is given that in place of zero.
//! - Allocation in `end` and `release`: the check of allocation runs `process` alone.
//! - A delayed part beside a dry path, unless [`Instance::with_longest_delay`] gives its length:
//!   an echo of half a second that allocates each time its line comes round passes.
//! - A NaN that stays in a delay longer than one second, such as an echo of 1.5 s.
//! - One of several outputs that is always zero, while another sounds.
//! - A Note Off lost while the node stays. The check of a removal sees that no note is left
//!   when the wire and the node go.
//! - A difference a phase hides: the node that joins later joins at frame 48,611, and a phase
//!   whose period divides that looks as if it had run from the start.
//! - What the app and the audio thread do to one value at the same time.
//! - Anything no check plays. A check can only find what happens with the sound and the events
//!   it gives.
//!
//! # Words used here
//!
//! - A *block* is the stretch of frames one call of a node computes.
//! - A node is *skipped* when it reported that it has nothing to do, and the graph does not call
//!   it.
//! - A *sink* is a node with no output, such as a meter: see [`Instance::with_readings`].
#![deny(unsafe_code)]

#[macro_use]
mod failure;
mod alloc;
mod check;
mod latency;
mod one_call;
mod release;
mod render;
mod rules;
mod script;
mod sink;

pub use alloc::Counting;
pub use check::IdleSummary;
pub use failure::{Check, Failure};
pub use latency::LatencyBy;
pub use one_call::{NodeCheck, Report, check_node};
pub use release::{Release, Released};
pub use render::{Calls, Rendered, render};
pub use rules::{
    Change, Gap, change_while_skipped_is_heard, event_while_skipped_is_heard,
    events_stay_within_the_declared_rate, every_change_wakes, f32_agrees_with_f64,
    first_call_equals_silence_before, idle_is_honest, latency_is_as_declared,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, process_does_not_allocate,
    removal_ends_what_it_started, silent_control_equals_knob, writes_every_output_sample,
};
pub use script::{
    InputBlock, Instance, MAX_CONTROLS, MAX_SIGNALS, Shape, Source, sound_between_silences,
};
pub use sink::{Combine, SinkReading};
