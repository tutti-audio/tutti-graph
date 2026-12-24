//! R46, D48, R99, T6 (iii): the output frame.

use crate::config;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tutti_buffers::{ChannelMap, Float};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, Declaration, Io, OutputFrame, PortViews, Processor, RenderMode,
};
use tutti_units::{Frame, Latency, Samples};

/// Records the output frame of every call.
struct Recorder(Arc<AtomicU64>);

impl<F: Float> Processor<F> for Recorder {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        self.0.store(io.output_frame().get(), Ordering::Relaxed);
    }
}

/// A rig whose node records `io.output_frame()` into the returned cell. `with_output` gives the node an
/// audio output; a tap has none.
fn recorder(with_output: bool, latency: usize) -> (NodeRig<f32>, Arc<AtomicU64>) {
    let cell = Arc::new(AtomicU64::new(u64::MAX));
    let mut declaration = Declaration::new();
    declaration.set_latency(Latency::new(Samples::new(latency)).unwrap());
    declaration.audio_input(ChannelMap::MONO);
    if with_output {
        declaration.audio_output(ChannelMap::MONO);
    }
    let rig = NodeRig::new(
        declaration,
        Box::new(Recorder(cell.clone())),
        config(RenderMode::Realtime),
    )
    .unwrap();
    (rig, cell)
}

/// The frame a node of arrival `arrival` records for block start `block_start` and alignment `alignment`.
fn recorded(
    rig: &mut NodeRig<f32>,
    cell: &AtomicU64,
    block_start: u64,
    alignment: usize,
    arrival: usize,
) -> u64 {
    let output = OutputFrame::new(
        Frame::new(block_start),
        Alignment::new(Samples::new(alignment)),
        Arrival::new(Samples::new(arrival)),
    );
    rig.run(Samples::new(8), output).unwrap();
    cell.load(Ordering::Relaxed)
}

/// A diamond: a source, a fast and a slow branch, a join and an output. Its arrivals are the largest
/// accumulated latency over the direct input paths: with the node latencies source 0, fast 10, slow
/// 100, join 20, the join arrives at 100 and the output at 120, which is `A`.
const ALIGNMENT: usize = 120;
const ARRIVALS: [(&str, usize); 5] = [
    ("source", 0),
    ("fast", 0),
    ("slow", 0),
    ("join", 100),
    ("output", 120),
];

#[test]
fn every_node_of_a_diamond_records_f_plus_a_less_its_arrival() {
    for (name, arrival) in ARRIVALS {
        let (mut rig, cell) = recorder(true, 7);
        for f in [0, 8, 512, 1_000_000] {
            assert_eq!(
                recorded(&mut rig, &cell, f, ALIGNMENT, arrival),
                f + ALIGNMENT as u64 - arrival as u64,
                "{name} at {f}"
            );
        }
    }
}

#[test]
fn a_node_with_no_in_wire_records_f_plus_a_and_an_output_records_f() {
    let (mut rig, cell) = recorder(true, 0);
    assert_eq!(
        recorded(&mut rig, &cell, 300, ALIGNMENT, 0),
        300 + ALIGNMENT as u64
    );
    assert_eq!(recorded(&mut rig, &cell, 300, ALIGNMENT, ALIGNMENT), 300);
}

#[test]
fn equal_arrivals_record_equal_frames_and_others_differ_by_the_difference() {
    let frames: Vec<u64> = ARRIVALS
        .iter()
        .map(|&(_, arrival)| {
            let (mut rig, cell) = recorder(true, 0);
            recorded(&mut rig, &cell, 4_096, ALIGNMENT, arrival)
        })
        .collect();
    // source, fast and slow arrive together.
    assert_eq!(frames[0], frames[1]);
    assert_eq!(frames[1], frames[2]);
    // The join arrives 100 after them, so it comes out 100 earlier; the output 20 earlier still.
    assert_eq!(frames[0] - frames[3], 100);
    assert_eq!(frames[3] - frames[4], 20);
}

#[test]
fn the_frame_is_never_below_f_for_a_node_that_arrives_no_later_than_a() {
    let (mut rig, cell) = recorder(true, 0);
    for arrival in 0..=ALIGNMENT {
        for f in [0, 1, 77] {
            assert!(recorded(&mut rig, &cell, f, ALIGNMENT, arrival) >= f);
        }
    }
}

#[test]
fn a_leaf_that_arrives_after_a_records_zero_in_the_first_blocks_and_f_less_the_excess_after() {
    // Arrival 200 against A = 120: the excess is 80.
    let (mut rig, cell) = recorder(true, 0);
    for f in [0, 40, 80] {
        assert_eq!(recorded(&mut rig, &cell, f, ALIGNMENT, 200), 0, "{f}");
    }
    for f in [81, 120, 1_000] {
        assert_eq!(recorded(&mut rig, &cell, f, ALIGNMENT, 200), f - 80, "{f}");
    }
}

#[test]
fn a_node_with_no_outputs_records_the_frame_of_its_input_whatever_its_latency() {
    // R99: the tap's own latency is not in the figure; its arrival is.
    for latency in [0, 5, 4_000] {
        let (mut tap, cell) = recorder(false, latency);
        assert_eq!(recorded(&mut tap, &cell, 2_000, ALIGNMENT, 100), 2_000 + 20);
    }
    // Two taps of equal arrival record equal frames.
    let (mut one, a) = recorder(false, 1);
    let (mut two, b) = recorder(false, 900);
    assert_eq!(
        recorded(&mut one, &a, 640, ALIGNMENT, 100),
        recorded(&mut two, &b, 640, ALIGNMENT, 100)
    );
}

#[test]
fn output_frame_is_the_saturating_value_of_f_plus_a_less_arrival() {
    let frame = |f: u64, a: usize, n: usize| {
        OutputFrame::new(
            Frame::new(f),
            Alignment::new(Samples::new(a)),
            Arrival::new(Samples::new(n)),
        )
        .frame()
        .get()
    };
    assert_eq!(frame(0, 0, 0), 0);
    assert_eq!(frame(10, 20, 5), 25);
    assert_eq!(frame(10, 20, 30), 0);
    assert_eq!(frame(10, 20, 31), 0);
    assert_eq!(frame(11, 20, 31), 0);
    assert_eq!(frame(12, 20, 31), 1);
    assert_eq!(frame(u64::MAX, 20, 0), u64::MAX);
}

#[test]
fn a_node_that_reads_a_published_transport_at_its_frame_sees_the_frame_it_comes_out_at() {
    // The session's transport, as a pure function of the frame.
    fn transport(frame: Frame) -> u64 {
        frame.get() * 3 + 1
    }
    struct Reader(Arc<AtomicU64>);
    impl<F: Float> Processor<F> for Reader {
        fn process(&mut self, io: &mut Io<'_, '_, F>) {
            self.0
                .store(transport(io.output_frame()), Ordering::Relaxed);
        }
    }
    let read = |arrival: usize| {
        let cell = Arc::new(AtomicU64::new(0));
        let mut declaration = Declaration::new();
        declaration.audio_input(ChannelMap::MONO);
        let mut rig = NodeRig::<f32>::new(
            declaration,
            Box::new(Reader(cell.clone())),
            config(RenderMode::Offline),
        )
        .unwrap();
        let output = OutputFrame::new(
            Frame::new(512),
            Alignment::new(Samples::new(ALIGNMENT)),
            Arrival::new(Samples::new(arrival)),
        );
        rig.run(Samples::new(8), output).unwrap();
        cell.load(Ordering::Relaxed)
    };
    // Two nodes of equal arrival read the same position; a later arrival reads an earlier one.
    assert_eq!(read(0), read(0));
    assert_eq!(read(0), transport(Frame::new(512 + ALIGNMENT as u64)));
    assert_eq!(read(100), transport(Frame::new(512 + 20)));
}

#[test]
fn the_rig_reads_follows_on_from_the_frames_and_the_skips_of_its_calls() {
    /// Records whether each call followed on, and reports idle while told to.
    struct Follows(Arc<AtomicU64>, Arc<AtomicBool>);
    impl<F: Float> Processor<F> for Follows {
        fn process(&mut self, io: &mut Io<'_, '_, F>) {
            self.0
                .store(u64::from(io.output_follows_on()), Ordering::Relaxed);
            if self.1.load(Ordering::Relaxed) {
                io.report_idle();
            }
        }
    }
    let (cell, idle) = (
        Arc::new(AtomicU64::new(9)),
        Arc::new(AtomicBool::new(false)),
    );
    let mut rig = NodeRig::<f32>::new(
        Declaration::new(),
        Box::new(Follows(cell.clone(), idle.clone())),
        config(RenderMode::Realtime),
    )
    .unwrap();
    rig.honour_idle(true);
    let at = |start: u64| OutputFrame::new(Frame::new(start), Alignment::ZERO, Arrival::ZERO);
    let follows = |rig: &mut NodeRig<f32>, frames: usize, start: u64| {
        rig.run(Samples::new(frames), at(start)).unwrap();
        cell.load(Ordering::Relaxed) == 1
    };
    assert!(!follows(&mut rig, 8, 100), "the first call");
    assert!(follows(&mut rig, 4, 108));
    assert!(follows(&mut rig, 8, 112), "after a block of another length");
    assert!(!follows(&mut rig, 8, 128), "a frame further on");
    assert!(!follows(&mut rig, 8, 128), "the same frame again");
    // A refused call changes nothing.
    assert!(rig.run(Samples::ZERO, at(500)).is_err());
    assert!(follows(&mut rig, 8, 136));
    idle.store(true, Ordering::Relaxed);
    assert!(follows(&mut rig, 8, 144));
    rig.run(Samples::new(8), at(152)).unwrap();
    assert!(rig.is_skipped());
    idle.store(false, Ordering::Relaxed);
    // An event or sound would wake it; so does turning the skipping off.
    rig.honour_idle(false);
    // Where the call before the skip ended: the skip alone breaks it.
    assert!(!follows(&mut rig, 8, 152), "after a skip");
    assert!(follows(&mut rig, 8, 160));
}

#[test]
fn an_io_reads_follows_on_only_where_the_output_frame_is_the_end_it_is_given() {
    let frame = OutputFrame::new(
        Frame::new(1_000),
        Alignment::new(Samples::new(ALIGNMENT)),
        Arrival::new(Samples::new(100)),
    );
    let follows = |output: OutputFrame| {
        let mut views = PortViews::<f32>::new();
        Io::new(&mut views, Samples::new(8), output)
            .unwrap()
            .output_follows_on()
    };
    assert!(!follows(frame));
    assert!(follows(frame.following(Some(Frame::new(1_020)))));
    // The block's start is not what is compared.
    assert!(!follows(frame.following(Some(Frame::new(1_000)))));
    assert!(!follows(frame.following(Some(Frame::new(1_019)))));
    assert!(!follows(frame.following(None)));
}
