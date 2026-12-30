//! The checks of a sink, against sinks that break one rule each and against one that breaks none.

use crate::pass;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_contract::{
    Combine, Instance, Shape, SinkReading, f32_agrees_with_f64, idle_is_honest,
    non_finite_input_does_not_latch, output_does_not_depend_on_the_cut, sound_between_silences,
};
use tutti_graph_node::{
    AudioInput, Declaration, Io, Node, PrepareContext, PrepareError, Processor, RenderConfig,
};
use tutti_rt_lock::Mutex;
use tutti_units::Samples;

const SHAPE: Shape = Shape {
    signals: 1,
    controls: 0,
};

const FRAMES: usize = 512;
const MEET: usize = 128;

/// What a probe does wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    None,
    /// Stamps a reading with the frame its block starts at.
    StampsTheBlockStart,
    /// Publishes the mean square of the block, not of the stream.
    MeasuresTheBlock,
    /// Publishes the last sample of the block where the largest is wanted.
    PeaksAtTheEnd,
    /// Drops the last frame of its stream in a block longer than 16.
    DropsAFrame,
    /// Reports idle while its input is silent.
    ReportsIdle,
    /// Its level takes in a NaN or an infinity and keeps it.
    Latches,
    /// Reads coarser in `f32`.
    CoarseAtF32,
    /// Its level is a zero whose sign follows the block's length. It breaks nothing.
    SignsItsZeros,
}

/// The cells of a probe: the level and its stamp, the peak of the last block, and its stream.
#[derive(Default)]
struct Cells {
    frame: AtomicU64,
    level: AtomicU64,
    peak: AtomicU64,
    stream: Mutex<Vec<(u64, f64)>>,
}

/// A sink of one mono signal: a one-pole level (`Combine::Latest`), the peak of each block
/// (`Combine::Largest`) and a copy of the signal (`Combine::Each`).
struct Probe {
    fault: Fault,
    cells: Arc<Cells>,
}

struct ProbeProcessor<F> {
    fault: Fault,
    cells: Arc<Cells>,
    signal: AudioInput,
    level: F,
}

impl<F: Float> Node<F> for Probe {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<F>>), PrepareError> {
        let mut ports = Declaration::new();
        let signal = ports.audio_input(ChannelMap::MONO);
        let processor = ProbeProcessor {
            fault: self.fault,
            cells: self.cells.clone(),
            signal,
            level: F::ZERO,
        };
        Ok((ports, Box::new(processor)))
    }
}

impl<F: Float> Processor<F> for ProbeProcessor<F> {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let start = io.output_frame().get();
        let frames = io.block_frames().get();
        let silent;
        {
            let (inputs, _) = io.audio();
            silent = inputs.is_silent(self.signal);
            let x = inputs.get(self.signal);
            let x = &x.plane(0)[..frames];
            let mut peak = F::ZERO;
            let mut sum = F::ZERO;
            let mut stream = self.cells.stream.try_lock().expect("one thread");
            for (i, &x) in x.iter().enumerate() {
                if x.is_finite() || self.fault == Fault::Latches {
                    self.level += F::lit(0.01) * (x * x - self.level);
                    peak = peak.max(x.abs());
                    sum += x * x;
                }
                if !(self.fault == Fault::DropsAFrame && frames > 16 && i + 1 == frames) {
                    let x: f64 = x.into();
                    // The room is made where the probe is, so the push allocates nothing here.
                    stream.push((start + i as u64, if x.is_finite() { x } else { 0.0 }));
                }
            }
            if self.fault == Fault::PeaksAtTheEnd {
                peak = x[frames - 1].abs();
            }
            let mut level: f64 = self.level.into();
            if self.fault == Fault::MeasuresTheBlock {
                level = Into::<f64>::into(sum) / frames as f64;
            }
            if self.fault == Fault::CoarseAtF32 && size_of::<F>() == 4 {
                level = (level * 100.0).round() / 100.0;
            }
            if self.fault == Fault::SignsItsZeros {
                level = if frames % 2 == 1 { -0.0 } else { 0.0 };
            }
            let stamp = if self.fault == Fault::StampsTheBlockStart {
                start
            } else {
                start + frames as u64
            };
            self.cells.frame.store(stamp, Ordering::Relaxed);
            self.cells.level.store(level.to_bits(), Ordering::Relaxed);
            self.cells
                .peak
                .store(Into::<f64>::into(peak).to_bits(), Ordering::Relaxed);
        }
        if silent && self.fault == Fault::ReportsIdle {
            io.report_idle();
        }
    }
}

fn sink<F: Float>(fault: Fault) -> Instance<F> {
    let cells = Arc::new(Cells {
        stream: Mutex::new(Vec::with_capacity(1 << 16)),
        ..Cells::default()
    });
    let node = Probe {
        fault,
        cells: cells.clone(),
    };
    read(Instance::new(node), move |_, readings| {
        let frame = cells.frame.load(Ordering::Relaxed);
        for (slot, cell, combine) in [
            (0, &cells.level, Combine::Latest),
            (1, &cells.peak, Combine::Largest),
        ] {
            readings.push(SinkReading {
                slot,
                frame,
                value: Some(f64::from_bits(cell.load(Ordering::Relaxed))),
                combine,
            });
        }
        let mut stream = cells.stream.try_lock().expect("one thread");
        readings.extend(stream.drain(..).map(|(frame, value)| SinkReading {
            slot: 2,
            frame,
            value: Some(value),
            combine: Combine::Each,
        }));
    })
}

/// A sink read by the call is given the frames of each call: their sum is the frame the probe
/// stamps after it, at every cut.
#[test]
fn a_sink_read_by_the_call_is_given_the_frames_of_each_call() {
    let make = || {
        let cells = Arc::new(Cells {
            stream: Mutex::new(Vec::with_capacity(1 << 16)),
            ..Cells::default()
        });
        let node = Probe {
            fault: Fault::None,
            cells: cells.clone(),
        };
        let mut at = 0;
        read(Instance::<f64>::new(node), move |frames, readings| {
            at += frames as u64;
            assert_eq!(
                at,
                cells.frame.load(Ordering::Relaxed),
                "after {frames} frames"
            );
            readings.push(SinkReading {
                slot: 0,
                frame: at,
                value: Some(1.0),
                combine: Combine::Latest,
            });
        })
    };
    pass(output_does_not_depend_on_the_cut(
        make,
        SHAPE,
        RenderConfig::default(),
    ));
}

fn cut(fault: Fault) {
    let config = RenderConfig::default();
    pass(output_does_not_depend_on_the_cut(
        || sink::<f64>(fault),
        SHAPE,
        config,
    ));
}

fn idle(fault: Fault) -> usize {
    pass(idle_is_honest(
        || sink::<f64>(fault),
        SHAPE,
        RenderConfig::default(),
        &sound_between_silences(64, 8),
    ))
    .skipped
}

fn widths(fault: Fault) {
    pass(f32_agrees_with_f64(
        || sink::<f32>(fault),
        || sink::<f64>(fault),
        SHAPE,
        RenderConfig::default(),
        None,
        1e-4,
    ));
}

fn finite(fault: Fault) {
    let config = RenderConfig::default();
    pass(non_finite_input_does_not_latch(
        || sink::<f64>(fault),
        SHAPE,
        config,
    ));
}

/// `instance` as a sink that is read by `read`.
fn read<F: Float>(
    instance: Instance<F>,
    read: impl FnMut(usize, &mut Vec<SinkReading>) + 'static,
) -> Instance<F> {
    instance.with_readings(Samples::new(FRAMES), Samples::new(MEET), read)
}

#[test]
fn a_sink_that_breaks_nothing_passes() {
    cut(Fault::None);
    assert_eq!(idle(Fault::None), 0);
    widths(Fault::None);
    finite(Fault::None);
}

#[test]
fn readings_of_the_two_zeros_are_one_reading() {
    cut(Fault::SignsItsZeros);
}

#[test]
#[should_panic(expected = "of slot 0 at frame")]
fn a_stamp_that_depends_on_the_cut_is_caught() {
    cut(Fault::StampsTheBlockStart);
}

#[test]
#[should_panic(expected = "of slot 0 at frame 128")]
fn a_value_that_depends_on_the_cut_is_caught() {
    cut(Fault::MeasuresTheBlock);
}

#[test]
#[should_panic(expected = "of slot 1 at frame 128")]
fn a_block_peak_that_is_not_the_largest_of_its_block_is_caught() {
    cut(Fault::PeaksAtTheEnd);
}

#[test]
#[should_panic(expected = "of slot 2 at frame")]
fn a_stream_that_loses_frames_in_long_blocks_is_caught() {
    cut(Fault::DropsAFrame);
}

#[test]
#[should_panic(expected = "honouring the idle reports")]
fn a_sink_that_reports_idle_is_caught() {
    let _ = idle(Fault::ReportsIdle);
}

#[test]
#[should_panic(expected = "f32 gives")]
fn a_sink_whose_widths_stray_is_caught() {
    widths(Fault::CoarseAtF32);
}

#[test]
#[should_panic(expected = "is still in the readings")]
fn a_sink_that_latches_a_nan_is_caught() {
    finite(Fault::Latches);
}

#[test]
#[should_panic(expected = "gives no reading")]
fn a_sink_that_is_never_read_is_refused() {
    pass(idle_is_honest(
        || {
            let node = Probe {
                fault: Fault::None,
                cells: Arc::new(Cells {
                    stream: Mutex::new(Vec::with_capacity(1 << 16)),
                    ..Cells::default()
                }),
            };
            read(Instance::<f64>::new(node), |_, _| {})
        },
        SHAPE,
        RenderConfig::default(),
        &sound_between_silences(64, 2),
    ));
}
