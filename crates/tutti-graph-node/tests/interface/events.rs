//! R80, R85 (the node's side): the events a processor reads and writes through `Io`.

use crate::config;
use std::sync::{Arc, Mutex};
use tutti_buffers::Float;
use tutti_events::{PushError, Timed};
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, Declaration, EventCapacity, EventInput, EventOutput, Io, OutputFrame,
    Processor, RenderMode,
};
use tutti_ump::Ump;
use tutti_units::{Frame, Latency, Samples};

fn at(offset: usize) -> Timed<Ump> {
    Timed {
        offset: Samples::new(offset),
        value: Ump::default(),
    }
}

fn at_zero() -> OutputFrame {
    OutputFrame::new(
        Frame::ZERO,
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    )
}

/// What each push of the table returned: `Ok`, or the error's name.
type Answers = Arc<Mutex<Vec<&'static str>>>;

/// Pushes at the given offsets and records the answers and `remaining()`.
struct Pusher {
    port: EventOutput,
    offsets: Vec<usize>,
    answers: Answers,
    remaining: Arc<Mutex<usize>>,
    entry_len: Arc<Mutex<usize>>,
}

impl<F: Float> Processor<F> for Pusher {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let mut out = io.event_output(self.port);
        *self.entry_len.lock().unwrap() = out.len();
        for &offset in &self.offsets {
            let answer = match out.push(at(offset)) {
                Ok(()) => "ok",
                Err(PushError::PastBlock(back)) => {
                    assert_eq!(back, at(offset));
                    "past block"
                }
                Err(PushError::OutOfOrder(back)) => {
                    assert_eq!(back, at(offset));
                    "out of order"
                }
                Err(PushError::Full(back)) => {
                    assert_eq!(back, at(offset));
                    "full"
                }
            };
            self.answers.lock().unwrap().push(answer);
        }
        *self.remaining.lock().unwrap() = out.remaining();
    }
}

#[test]
fn pushes_are_checked_against_the_blocks_frames_and_the_ports_capacity() {
    let declaration = Declaration::new(Latency::ZERO)
        .event_output(EventCapacity::new(4).unwrap())
        .build()
        .unwrap();
    let [port] = declaration.event_outputs().indices().unwrap();
    let answers = Answers::default();
    let remaining = Arc::new(Mutex::new(usize::MAX));
    let entry_len = Arc::new(Mutex::new(usize::MAX));
    let node = Pusher {
        port,
        // 0, 3, 3, 7 are accepted at 8 frames; 8 is past the block; 2 follows 7; the fifth is full.
        offsets: vec![0, 3, 3, 7, 8, 2, 7],
        answers: answers.clone(),
        remaining: remaining.clone(),
        entry_len: entry_len.clone(),
    };
    let mut rig = NodeRig::<f32>::new(declaration, Box::new(node), config(RenderMode::Realtime));
    rig.run(Samples::new(8), at_zero()).unwrap();
    assert_eq!(
        *answers.lock().unwrap(),
        ["ok", "ok", "ok", "ok", "past block", "out of order", "full"]
    );
    assert_eq!(*remaining.lock().unwrap(), 0);
    assert_eq!(rig.event_output(port).len(), 4);
    // The port is empty on entry to each call.
    assert_eq!(*entry_len.lock().unwrap(), 0);
    rig.run(Samples::new(8), at_zero()).unwrap();
    assert_eq!(*entry_len.lock().unwrap(), 0);
}

#[test]
fn an_event_that_is_past_the_block_and_out_of_order_is_past_the_block() {
    let declaration = Declaration::new(Latency::ZERO)
        .event_output(EventCapacity::new(4).unwrap())
        .build()
        .unwrap();
    let [port] = declaration.event_outputs().indices().unwrap();
    let answers = Answers::default();
    let node = Pusher {
        port,
        offsets: vec![6, 9],
        answers: answers.clone(),
        remaining: Arc::default(),
        entry_len: Arc::default(),
    };
    let mut rig = NodeRig::<f32>::new(declaration, Box::new(node), config(RenderMode::Realtime));
    rig.run(Samples::new(8), at_zero()).unwrap();
    assert_eq!(*answers.lock().unwrap(), ["ok", "past block"]);
}

/// Copies its event input to its event output and records what it read.
struct Relay {
    from: EventInput,
    to: EventOutput,
    read: Arc<Mutex<Vec<usize>>>,
}

impl<F: Float> Processor<F> for Relay {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let offsets: Vec<Timed<Ump>> = io
            .event_input(self.from)
            .iter()
            .map(|e| Timed {
                offset: e.offset,
                value: *e.value,
            })
            .collect();
        *self.read.lock().unwrap() = offsets.iter().map(|e| e.offset.get()).collect();
        let mut out = io.event_output(self.to);
        for event in offsets {
            out.push(event).unwrap();
        }
    }
}

#[test]
fn the_events_a_node_reads_are_the_sorted_ones_inside_the_block() {
    let declaration = Declaration::new(Latency::ZERO)
        .event_input()
        .event_output(EventCapacity::new(8).unwrap())
        .build()
        .unwrap();
    let [from] = declaration.event_inputs().indices().unwrap();
    let [to] = declaration.event_outputs().indices().unwrap();
    let read = Arc::new(Mutex::new(Vec::new()));
    let mut rig = NodeRig::<f32>::new(
        declaration,
        Box::new(Relay {
            from,
            to,
            read: read.clone(),
        }),
        config(RenderMode::Realtime),
    );
    let frames = Samples::new(16);
    {
        let mut inbox = rig.event_input_mut(from).events_mut(frames);
        for offset in [0, 3, 3, 15] {
            inbox.push(at(offset)).unwrap();
        }
    }
    rig.run(frames, at_zero()).unwrap();
    assert_eq!(*read.lock().unwrap(), [0, 3, 3, 15]);
    let relayed: Vec<usize> = rig
        .event_output(to)
        .events(frames)
        .iter()
        .map(|e| e.offset.get())
        .collect();
    assert_eq!(relayed, [0, 3, 3, 15]);
}

#[test]
fn a_node_that_counts_its_refusals_owns_the_count() {
    // R85: a refusal is returned to the node, which counts it; `Io` has no counter of its own.
    struct Counts(Arc<Mutex<u64>>, EventOutput);
    impl<F: Float> Processor<F> for Counts {
        fn process(&mut self, io: &mut Io<'_, '_, F>) {
            let mut out = io.event_output(self.1);
            for _ in 0..5 {
                if matches!(out.push(at(0)), Err(PushError::Full(_))) {
                    *self.0.lock().unwrap() += 1;
                }
            }
        }
    }
    let declaration = Declaration::new(Latency::ZERO)
        .event_output(EventCapacity::new(2).unwrap())
        .build()
        .unwrap();
    let [port] = declaration.event_outputs().indices().unwrap();
    let lost = Arc::new(Mutex::new(0));
    let mut rig = NodeRig::<f32>::new(
        declaration,
        Box::new(Counts(lost.clone(), port)),
        config(RenderMode::Realtime),
    );
    rig.run(Samples::new(4), at_zero()).unwrap();
    assert_eq!(*lost.lock().unwrap(), 3);
}
