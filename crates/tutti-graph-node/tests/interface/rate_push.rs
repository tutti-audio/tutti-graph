//! R139 (the node's side): an event past the rate of its port is refused at the push, given back and
//! counted; the rate is a window of the largest block, kept across blocks.

use crate::config;
use std::sync::{Arc, Mutex};
use tutti_buffers::Float;
use tutti_events::{PushError, Timed};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, Declaration, EventInPlace, EventOutput, FixedRate, Io, OutputFrame,
    Processor, RenderMode,
};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

fn at(offset: usize) -> Timed<Ump> {
    Timed {
        offset: Samples::new(offset),
        value: Ump::default(),
    }
}

fn block_at(start: u64) -> OutputFrame {
    OutputFrame::new(
        Frame::new(start),
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    )
}

type Answers = Arc<Mutex<Vec<bool>>>;

/// Pushes one event at each offset and records whether each was taken.
struct Pusher {
    port: EventOutput,
    offsets: Vec<usize>,
    taken: Answers,
}

impl<F: Float> Processor<F> for Pusher {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let mut out = io.event_output(self.port);
        for &offset in &self.offsets {
            let answer = match out.push(at(offset)) {
                Ok(()) => true,
                Err(PushError::Full(back)) => {
                    assert_eq!(back, at(offset), "the refused event comes back");
                    false
                }
                Err(other) => panic!("{other:?}"),
            };
            self.taken.lock().unwrap().push(answer);
        }
    }
}

fn pusher(rate: u32, offsets: Vec<usize>) -> (NodeRig<f32>, Answers) {
    let declaration = Declaration::builder()
        .event_output(FixedRate::new(rate).unwrap())
        .build()
        .unwrap();
    let [port] = declaration.event_outputs().indices().unwrap();
    let taken = Answers::default();
    let node = Pusher {
        port,
        offsets,
        taken: Arc::clone(&taken),
    };
    let rig = NodeRig::new(declaration, Box::new(node), config(RenderMode::Realtime));
    (rig, taken)
}

#[test]
fn a_push_past_the_rate_of_the_source_is_refused_at_the_push_and_returned() {
    // A rate of 2 in any 64 frames: the third event of a block is refused.
    let (mut rig, taken) = pusher(2, vec![0, 10, 20]);
    rig.run(Samples::new(32), block_at(0)).unwrap();
    assert_eq!(*taken.lock().unwrap(), [true, true, false]);
    assert_eq!(rig.rate_refused(), 1);
}

#[test]
fn the_window_slides_across_blocks_and_counts_by_frame() {
    // Rate 2 in any 64 frames, two pushes per block at offsets 0 and 10. Block 0 (frames 0..32)
    // takes 0 and 10. Block 1 (32..64) refuses 32 and 42: the window back from each still holds 0
    // and 10. Block 2 (64..96) takes 64, a whole window after 0, and 74, a whole window after 10.
    let (mut rig, taken) = pusher(2, vec![0, 10]);
    for start in [0, 32, 64] {
        rig.run(Samples::new(32), block_at(start)).unwrap();
    }
    assert_eq!(
        *taken.lock().unwrap(),
        [true, true, false, false, true, true]
    );
    assert_eq!(rig.rate_refused(), 2);
}

#[test]
fn a_rate_of_zero_refuses_every_event() {
    let (mut rig, taken) = pusher(0, vec![0, 5]);
    rig.run(Samples::new(8), block_at(0)).unwrap();
    assert_eq!(*taken.lock().unwrap(), [false, false]);
    assert_eq!(rig.rate_refused(), 2);
}

#[test]
fn an_event_a_whole_window_after_the_oldest_is_taken_and_one_frame_less_is_not() {
    // Rate 1 in any 64 frames: 0 is taken, 63 refused; then 64 is taken and 127 refused.
    let (mut rig, taken) = pusher(1, vec![0, 63]);
    rig.run(Samples::new(64), block_at(0)).unwrap();
    rig.run(Samples::new(64), block_at(64)).unwrap();
    assert_eq!(*taken.lock().unwrap(), [true, false, true, false]);
}

/// Pushes at the given offsets into an in-place port.
struct Adder {
    port: EventInPlace,
    offsets: Vec<usize>,
    taken: Answers,
}

impl<F: Float> Processor<F> for Adder {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let mut events = io.event_in_place(self.port);
        for &offset in &self.offsets {
            let taken = events.push(at(offset)).is_ok();
            self.taken.lock().unwrap().push(taken);
        }
    }
}

#[test]
fn the_events_an_in_place_port_holds_count_against_its_rate() {
    // The rig's in-place input runs at one event per frame of the largest block, 64, and the node
    // adds 1: a rate of 65. Holding 64 input events, the node's first push is taken and its second
    // is refused by the rate, which counts it; uncounted, the input would leave the rate room.
    let declaration = Declaration::builder()
        .event_in_place(FixedRate::new(1).unwrap())
        .build()
        .unwrap();
    let [port] = declaration.event_in_place().indices().unwrap();
    let taken = Answers::default();
    let node = Adder {
        port,
        offsets: vec![63, 63],
        taken: Arc::clone(&taken),
    };
    let mut rig = NodeRig::<f32>::new(declaration, Box::new(node), config(RenderMode::Realtime));
    {
        let mut events = rig.event_in_place(port).events_mut(Samples::new(64));
        for offset in 0..64 {
            events.push(at(offset)).unwrap();
        }
    }
    rig.run(Samples::new(64), block_at(0)).unwrap();
    assert_eq!(*taken.lock().unwrap(), [true, false]);
    assert_eq!(
        rig.rate_refused(),
        1,
        "the second push is refused by the rate"
    );
}

#[test]
fn a_second_io_over_one_table_does_not_count_the_stored_events_again() {
    let declaration = Declaration::builder()
        .event_in_place(FixedRate::new(1).unwrap())
        .build()
        .unwrap();
    let [port] = declaration.event_in_place().indices().unwrap();
    // A rate of 2 with one event stored: after the first `Io` counts it, one push is left, and a second
    // `Io` over the same table leaves it so.
    let mut state = tutti_graph_node::EventPortState::new(
        tutti_graph_node::RateLimiter::new(
            tutti_graph_node::Rate::new(2),
            config(RenderMode::Realtime).max_block(),
        )
        .unwrap(),
    );
    state.set_len(1);
    let mut slots = vec![at(0); 3];
    let mut views = tutti_graph_node::PortViews::<f32>::new();
    views.push_event_in_place(&mut slots, &mut state).unwrap();
    let first = Io::new(&mut views, Samples::new(8), block_at(0)).unwrap();
    let _ = first.block_frames();
    let mut io = Io::new(&mut views, Samples::new(8), block_at(0)).unwrap();
    let mut events = io.event_in_place(port);
    assert!(events.push(at(1)).is_ok());
    assert!(matches!(events.push(at(2)), Err(PushError::Full(_))));
}
