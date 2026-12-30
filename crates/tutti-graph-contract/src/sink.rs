//! The checks of a sink: a node with no audio and no event output, whose result an app reads.
//!
//! A sink is measured by its readings ([`Instance::with_readings`]).

use crate::check::{BOTH, IdleSummary, Pass, assert_events_reach, max_block, through_rig};
use crate::script::{InputBlock, Instance, Shape, Source, standard_blocks};
use std::collections::BTreeMap;
use tutti_buffers::Float;
use tutti_graph_node::RenderConfig;
use tutti_units::Samples;

/// How the readings of one slot are compared between two cuts of a stream.
///
/// # Examples
///
/// ```
/// use tutti_graph_contract::{Combine, SinkReading};
///
/// // The level a meter holds at frame 512.
/// let level = SinkReading::new(0, 512, Some(0.5), Combine::Latest);
/// assert_eq!(level.value, Some(0.5));
/// ```
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combine {
    /// The value at the frame the reading is stamped with: at a frame both cuts end a block on,
    /// the last reading of the slot is the same, stamp and value.
    Latest,
    /// The largest value within the call that wrote it, such as the peak of a block: between two
    /// frames both cuts end a block on, the largest reading of the slot is the same.
    Largest,
    /// An item of a stream, such as a frame of a tap: every item is the same, at the same frame,
    /// in the same order.
    Each,
}

/// One value a sink showed the app.
///
/// See [`Combine`] for an example.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SinkReading {
    /// Which reading this is, such as a channel: readings of one slot are compared with each
    /// other.
    pub slot: usize,
    /// The graph frame the reading is stamped with.
    pub frame: u64,
    /// The value, or `None` for a reading of nothing yet.
    pub value: Option<f64>,
    /// How the slot is compared between two cuts.
    pub combine: Combine,
}

impl SinkReading {
    /// A reading of `value` in `slot`, stamped `frame`, compared as `combine` says.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_graph_contract::{Combine, SinkReading};
    ///
    /// let level = SinkReading::new(0, 512, Some(0.5), Combine::Latest);
    /// assert_eq!((level.slot, level.frame, level.value), (0, 512, Some(0.5)));
    /// ```
    #[must_use]
    pub const fn new(slot: usize, frame: u64, value: Option<f64>, combine: Combine) -> Self {
        Self {
            slot,
            frame,
            value,
            combine,
        }
    }
}

/// What reads the readings of a sink.
type Read = Box<dyn FnMut(usize, &mut Vec<SinkReading>)>;

/// How a sink's case is read: [`Instance::with_readings`].
pub(crate) struct Readings {
    /// The frames the readings are compared over across cuts, and played before and after a
    /// block of non-finite input.
    pub(crate) over: usize,
    /// The frames between those every cut ends a block on.
    pub(crate) cut_every: usize,
    pub(crate) read: Read,
}

impl<F: Float> Instance<F> {
    /// Makes the node a sink: a check compares what `read` gives where it would compare outputs.
    ///
    /// A sink, such as a meter or a tap, has no output. `read` is called after every call of the
    /// node with the frames of that call, and appends to the list the current value of every
    /// gauge, or every item of a stream that arrived since the last call.
    ///
    /// The check of the cut plays `over` frames, cut in every way it cuts a stream, with every
    /// cut ending a block on each multiple of `cut_every`, and compares there.
    ///
    /// # Examples
    ///
    /// A meter that holds the highest sample it has seen:
    ///
    /// ```
    /// # use std::sync::{Arc, atomic::{AtomicU32, Ordering}};
    /// # use tutti_buffers::ChannelMap;
    /// # use tutti_graph_node::{AudioInput, Declaration, Io, Node, PrepareContext, PrepareError,
    /// #     Processor, RenderConfig};
    /// use tutti_graph_contract::{
    ///     Combine, Instance, Shape, SinkReading, output_does_not_depend_on_the_cut,
    /// };
    /// use tutti_units::Samples;
    ///
    /// # struct Peak(Arc<AtomicU32>);
    /// # struct Meter { input: AudioInput, peak: Arc<AtomicU32>, frame: u64 }
    /// # impl Node<f32> for Peak {
    /// #     fn prepare(&mut self, _: &mut PrepareContext<'_>)
    /// #         -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
    /// #         let mut ports = Declaration::new();
    /// #         let input = ports.audio_input(ChannelMap::MONO);
    /// #         let meter = Meter { input, peak: self.0.clone(), frame: 0 };
    /// #         Ok((ports, Box::new(meter)))
    /// #     }
    /// # }
    /// # impl Processor<f32> for Meter {
    /// #     fn process(&mut self, io: &mut Io<'_, '_, f32>) {
    /// #         let (inputs, _) = io.audio();
    /// #         let loudest = inputs.get(self.input).plane(0).iter().fold(0.0_f32, |a, x| a.max(x.abs()));
    /// #         let held = f32::from_bits(self.peak.load(Ordering::Relaxed));
    /// #         self.peak.store(held.max(loudest).to_bits(), Ordering::Relaxed);
    /// #     }
    /// # }
    /// let make = || {
    ///     let peak = Arc::new(AtomicU32::new(0));
    ///     let mut frame = 0;
    ///     let reading = peak.clone();
    ///     Instance::new(Peak(peak)).with_readings(
    ///         Samples::new(4_800),
    ///         Samples::new(768),
    ///         move |frames, out| {
    ///             frame += frames as u64;
    ///             let value = Some(f64::from(f32::from_bits(reading.load(Ordering::Relaxed))));
    ///             out.push(SinkReading::new(0, frame, value, Combine::Latest));
    ///         },
    ///     )
    /// };
    /// let shape = Shape::new(1, 0);
    /// output_does_not_depend_on_the_cut(make, shape, RenderConfig::default())?;
    /// # Ok::<(), tutti_graph_contract::Failure>(())
    /// ```
    #[must_use]
    pub fn with_readings(
        mut self,
        over: Samples,
        cut_every: Samples,
        read: impl FnMut(usize, &mut Vec<SinkReading>) + 'static,
    ) -> Self {
        self.readings = Some(Readings {
            over: over.get(),
            cut_every: cut_every.get().max(1),
            read: Box::new(read),
        });
        self
    }
}

/// The readings taken after the calls of each step of a script.
struct Taken {
    steps: Vec<Vec<SinkReading>>,
    skipped: usize,
}

/// Plays `script` into the sink and reads it after every call.
fn taken<F: Float>(
    mut instance: Instance<F>,
    config: RenderConfig,
    shape: Shape,
    script: &[InputBlock],
    pass: Pass,
) -> Taken {
    let mut steps = vec![Vec::new(); script.len()];
    let mut skipped = 0;
    let Some(mut readings) = instance.readings.take() else {
        broke!("the instance has no readings: it was not given them with `with_readings`");
    };
    let driven = through_rig(
        instance,
        config,
        shape,
        script,
        pass,
        0,
        |block, _, rig, wiring| {
            require!(
                wiring.outputs.is_empty() && wiring.event_outputs.is_empty(),
                "a node with outputs is no sink: the checks of the output compare it",
            );
            skipped += usize::from(rig.is_skipped());
            (readings.read)(script[block].frames, &mut steps[block]);
        },
    );
    assert_events_reach(&driven.delivered);
    require_that!(
        steps
            .iter()
            .flatten()
            .any(|reading| reading.value.is_some()),
        "the sink gives no reading in the frames the check plays"
    );
    Taken { steps, skipped }
}

/// The bits of a value, `None` apart from every number.
fn bits(value: Option<f64>) -> Option<u64> {
    value.map(f64::to_bits)
}

fn same(a: &SinkReading, b: &SinkReading) -> bool {
    let value = match (bits(a.value), bits(b.value)) {
        (Some(a), Some(b)) => crate::check::is_same_sample(a, b),
        (a, b) => a == b,
    };
    a.slot == b.slot && a.frame == b.frame && value
}

fn say(reading: Option<&SinkReading>) -> String {
    reading.map_or_else(
        || "no reading".to_owned(),
        |r| format!("{:?} of slot {} at frame {}", r.value, r.slot, r.frame),
    )
}

/// Panics at the first reading where `a` and `b` differ.
fn assert_same_readings(a: &[SinkReading], b: &[SinkReading], what: &str) {
    let differs =
        |at: &usize| !matches!((a.get(*at), b.get(*at)), (Some(a), Some(b)) if same(a, b));
    if let Some(at) = (0..a.len().max(b.len())).find(differs) {
        broke!("{what}: {} against {}", say(a.get(at)), say(b.get(at)));
    }
}

/// The larger of two readings' values, a reading of nothing below every number and a NaN above, so
/// that a NaN is not lost.
fn larger(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(if a.total_cmp(&b).is_ge() { a } else { b }),
        (a, None) => a,
        (None, b) => b,
    }
}

/// What two cuts of one stream must agree on, `meet` naming the steps that end at a frame every cut
/// ends a block on.
fn combined(steps: &[Vec<SinkReading>], meet: &[bool]) -> Vec<SinkReading> {
    let mut out = Vec::new();
    let mut latest = BTreeMap::new();
    let mut largest: BTreeMap<usize, SinkReading> = BTreeMap::new();
    for (step, &meet) in steps.iter().zip(meet) {
        for &reading in step {
            match reading.combine {
                Combine::Latest => {
                    latest.insert(reading.slot, reading);
                }
                Combine::Largest => {
                    let kept = largest.entry(reading.slot).or_insert(reading);
                    *kept = SinkReading {
                        value: larger(kept.value, reading.value),
                        ..reading
                    };
                }
                Combine::Each => out.push(reading),
            }
        }
        if meet {
            out.extend(latest.values().copied());
            out.extend(std::mem::take(&mut largest).into_values());
        }
    }
    // Stable, so the items of a stream keep their order.
    out.sort_by_key(|reading| (reading.slot, reading.frame));
    out
}

/// The readings of a sink do not depend on where the blocks were cut, nor on whether an input of
/// zeros is marked silent.
///
/// `frames` frames of noise are played in stretches of `meet` frames, each stretch cut into blocks
/// of 1, 7, 16, 17, 64 frames or the longest (the last of a stretch shorter), so that every cut
/// ends a block on every multiple of `meet`. What the cuts must agree on there is stated by each
/// reading's [`Combine`]. The control inputs are silent (marked and not) and then carry noise. The
/// cells stay where the constructor put them: the `tweak` of the [`Instance`] is not called, and a
/// tweak at a frame is.
///
/// # Panics
///
/// When a reading differs, the sink gives none, or the node has an output or panics.
pub(crate) fn readings_do_not_depend_on_the_cut<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    frames: usize,
    meet: usize,
) {
    let longest = max_block(config).min(meet);
    for control in [Source::Silence, Source::Noise(0.25)] {
        let mut stream = |cut: usize, pass: Pass| {
            let cut = cut.min(longest);
            let (mut script, mut meets) = (Vec::new(), Vec::new());
            let mut at = 0;
            while at < frames {
                let block = cut.min(meet - at % meet).min(frames - at);
                script.push(InputBlock::new(block, Source::Noise(0.5), control));
                at += block;
                meets.push(at % meet == 0 || at == frames);
            }
            let mut sink = make();
            sink.tweak = Box::new(|_| {});
            combined(&taken(sink, config, shape, &script, pass).steps, &meets)
        };
        let whole = stream(longest, Pass::UNFLAGGED);
        for pass in BOTH {
            for cut in [1, 7, 16, 17, 64, longest] {
                let cut_readings = stream(cut, pass);
                assert_same_readings(
                    &cut_readings,
                    &whole,
                    &format!(
                        "control {control:?}, {}: cut into blocks of {cut} frames against unmarked blocks of {longest}",
                        crate::check::marking(pass)
                    ),
                );
            }
        }
    }
}

/// Honouring the idle reports of a sink and dropping them give the same readings after every block,
/// stamps and values.
///
/// The script is played twice with every input of exact zeros marked silent: with the reports
/// honoured the node is skipped while it is idle, as the renderer skips it. A sink that reports
/// idle while a reader expects its stamp or its stream to go on fails.
///
/// # Panics
///
/// When a reading differs, the sink gives none, or the node has an output or panics.
#[must_use]
pub(crate) fn idle_reports_keep_the_readings<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    script: &[InputBlock],
) -> IdleSummary {
    let honoured = taken(make(), config, shape, script, Pass::HONOURING);
    let ignored = taken(make(), config, shape, script, Pass::FLAGGED);
    for (block, (a, b)) in honoured.steps.iter().zip(&ignored.steps).enumerate() {
        assert_same_readings(
            a,
            b,
            &format!("block {block}: honouring the idle reports against dropping them"),
        );
    }
    IdleSummary {
        blocks: script.len(),
        skipped: honoured.skipped,
    }
}

/// The blocks two sinks are compared over: the standard ones, twelve times.
pub(crate) fn blocks_of_a_comparison(config: RenderConfig) -> Vec<InputBlock> {
    std::iter::repeat_n(standard_blocks(max_block(config), Source::Silence), 12)
        .flatten()
        .collect()
}

/// The `f32` and the `f64` sink publish the same readings after every block, at the same stamps and
/// with values within `bound`.
///
/// # Panics
///
/// When a stamp differs or a value is further than `bound` from the other's, the sink gives no
/// reading, or a node has an output or panics.
pub(crate) fn f32_readings_agree_with_f64(
    mut narrow: impl FnMut() -> Instance<f32>,
    mut wide: impl FnMut() -> Instance<f64>,
    shape: Shape,
    config: RenderConfig,
    script: &[InputBlock],
    bound: f64,
) {
    let narrow = taken(narrow(), config, shape, script, Pass::FLAGGED);
    let wide = taken(wide(), config, shape, script, Pass::FLAGGED);
    for (block, (a, b)) in narrow.steps.iter().zip(&wide.steps).enumerate() {
        for at in 0..a.len().max(b.len()) {
            let agree = match (a.get(at), b.get(at)) {
                (Some(a), Some(b)) => {
                    a.slot == b.slot
                        && a.frame == b.frame
                        && match (a.value, b.value) {
                            // Equal first, for the infinity of silence.
                            (Some(a), Some(b)) => a == b || (a - b).abs() <= bound,
                            (a, b) => a == b,
                        }
                }
                _ => false,
            };
            require!(
                agree,
                "block {block}: f32 gives {}, f64 gives {}, further apart than {bound:e}",
                say(a.get(at)),
                say(b.get(at)),
            );
        }
    }
}

/// A NaN or an infinity in the input of a sink leaves no reading that is NaN or `+inf` behind it.
///
/// A block of NaN, then one of `+inf` and one of `-inf`, is fed to every signal input, then the
/// same to every control input; `after` frames of sound follow each (enough for the sink's slowest
/// reading to have a value), and then silence. Every reading stamped more than one block after the
/// bad block is a number or `-inf` (the level of silence).
///
/// # Panics
///
/// When such a reading is NaN or `+inf`, the sink gives none, or the node has an output or panics.
pub(crate) fn non_finite_input_leaves_readings_finite<F: Float>(
    mut make: impl FnMut() -> Instance<F>,
    shape: Shape,
    config: RenderConfig,
    after: usize,
) {
    let block = max_block(config).min(64);
    let sound = InputBlock::new(block, Source::Noise(0.5), Source::Silence);
    let silence = InputBlock::new(block, Source::Silence, Source::Silence);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for on_controls in [false, true] {
            if on_controls && shape.controls == 0 {
                continue;
            }
            let loud = if on_controls {
                InputBlock::new(block, Source::Noise(0.5), Source::Constant(bad))
            } else {
                InputBlock::new(block, Source::Constant(bad), Source::Silence)
            };
            let mut script = vec![sound, loud];
            script.extend(std::iter::repeat_n(sound, after.div_ceil(block)));
            script.extend([silence; 8]);
            let clear_from = 3 * block as u64;
            for pass in BOTH {
                let taken = taken(make(), config, shape, &script, pass);
                for reading in taken.steps.iter().flatten() {
                    let latched = reading.frame >= clear_from
                        && reading
                            .value
                            .is_some_and(|v| v.is_nan() || v == f64::INFINITY);
                    require!(
                        !latched,
                        "{} on the {} inputs is still in the readings: {}",
                        crate::check::bad_value_name(bad),
                        if on_controls { "control" } else { "signal" },
                        say(Some(reading)),
                    );
                }
            }
        }
    }
}

/// The largest block of `config`, in frames.
pub(crate) fn largest_block(config: RenderConfig) -> usize {
    max_block(config)
}
