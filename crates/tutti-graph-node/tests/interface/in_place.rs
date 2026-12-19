//! D69, D71 (the node's side): an in-place port is one buffer that is the node's input on entry and
//! its output after the call, and each port index is the wire end that holds it.

use crate::config;
use tutti_buffers::{ChannelMap, Float};
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, AudioMut, AudioSink, AudioSource, Declaration, EventMut, EventSink,
    EventSource, FixedRate, Io, OutputFrame, Processor, RenderMode,
};
use tutti_ump::Ump;
use tutti_units::{Frame, Latency, Samples};

fn at_zero() -> OutputFrame {
    OutputFrame::new(
        Frame::ZERO,
        Alignment::new(Samples::ZERO),
        Arrival::new(Samples::ZERO),
    )
}

/// Doubles what its in-place audio port holds.
struct Double(AudioMut);

impl<F: Float> Processor<F> for Double {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let two = F::from_design(2.0);
        for plane in io.audio_mut(self.0).iter_mut() {
            plane.iter_mut().for_each(|x| *x *= two);
        }
    }
}

#[test]
fn an_in_place_audio_port_holds_the_input_on_entry_and_the_output_after() {
    let declaration = Declaration::new(Latency::ZERO)
        .audio_mut(ChannelMap::STEREO)
        .build()
        .unwrap();
    let [port] = declaration.audio_muts().indices().unwrap();
    let mut rig = NodeRig::<f32>::new(
        declaration,
        Box::new(Double(port)),
        config(RenderMode::Realtime),
    );
    {
        let mut buffer = rig.audio_mut(port);
        for (channel, plane) in buffer.iter_mut().enumerate() {
            for (frame, x) in plane.iter_mut().enumerate() {
                *x = (channel * 100 + frame) as f32;
            }
        }
    }
    rig.run(Samples::new(8), at_zero()).unwrap();
    let buffer = rig.audio_mut(port);
    for (channel, plane) in buffer.iter().enumerate() {
        // The call doubled the block's eight frames and left the rest of the buffer as it was.
        for (frame, x) in plane.iter().enumerate() {
            let held_in = (channel * 100 + frame) as f32;
            let expected = if frame < 8 { 2.0 * held_in } else { held_in };
            assert_eq!(*x, expected, "channel {channel} frame {frame}");
        }
    }
}

/// Adds one to the first word of every event of its in-place event port, drops those at odd offsets
/// and adds one event at the block's last frame.
struct Edit(EventMut);

impl<F: Float> Processor<F> for Edit {
    fn process(&mut self, io: &mut Io<'_, '_, F>) {
        let frames = io.block_frames();
        let mut events = io.event_mut(self.0);
        events.retain(|event| event.offset.get() % 2 == 0);
        for value in events.values_mut() {
            *value = Ump::masked([value.words()[0] + 1, 0, 0, 0]);
        }
        let last = Timed {
            offset: Samples::new(frames.get() - 1),
            value: Ump::default(),
        };
        events.push(last).unwrap();
    }
}

fn event(offset: usize, word: u32) -> Timed<Ump> {
    Timed {
        offset: Samples::new(offset),
        value: Ump::masked([word, 0, 0, 0]),
    }
}

#[test]
fn an_in_place_event_port_holds_the_input_events_on_entry_and_the_output_after() {
    let declaration = Declaration::new(Latency::ZERO)
        .event_mut(FixedRate::new(1).unwrap())
        .build()
        .unwrap();
    let [port] = declaration.event_muts().indices().unwrap();
    let mut rig = NodeRig::<f32>::new(
        declaration,
        Box::new(Edit(port)),
        config(RenderMode::Realtime),
    );
    {
        let mut events = rig.event_mut(port).events_mut(Samples::new(8));
        for (offset, word) in [(0, 10), (1, 20), (2, 30), (5, 40)] {
            events.push(event(offset, word)).unwrap();
        }
    }
    rig.run(Samples::new(8), at_zero()).unwrap();
    let left: Vec<(usize, u32)> = rig
        .event_mut(port)
        .events(Samples::new(8))
        .iter()
        .map(|event| (event.offset.get(), event.value.words()[0]))
        .collect();
    // The pushed event comes after the edit, so it keeps its own word.
    assert_eq!(left, [(0, 11), (2, 31), (7, 0)]);
}

/// Panics on every call.
struct Panics;

impl<F: Float> Processor<F> for Panics {
    fn process(&mut self, _: &mut Io<'_, '_, F>) {
        panic!("a bug in the node");
    }
}

#[test]
fn a_node_that_panics_leaves_its_in_place_ports_silent_and_empty() {
    let declaration = Declaration::new(Latency::ZERO)
        .audio_mut(ChannelMap::MONO)
        .event_mut(FixedRate::ZERO)
        .build()
        .unwrap();
    let [audio] = declaration.audio_muts().indices().unwrap();
    let [events] = declaration.event_muts().indices().unwrap();
    let mut rig = NodeRig::<f32>::new(declaration, Box::new(Panics), config(RenderMode::Realtime));
    rig.audio_mut(audio)
        .iter_mut()
        .for_each(|plane| plane.fill(1.0));
    rig.event_mut(events)
        .events_mut(Samples::new(8))
        .push(event(3, 1))
        .unwrap();
    rig.run(Samples::new(8), at_zero()).unwrap();
    assert_eq!(rig.panic_message(), Some("a bug in the node"));
    assert!(
        rig.audio_mut(audio)
            .iter()
            .all(|plane| plane.iter().all(|x| x.to_bits() == 0))
    );
    assert!(rig.event_mut(events).events(Samples::new(8)).is_empty());
}

#[test]
fn each_port_index_converts_into_the_wire_end_that_holds_it_and_prints_as_its_port() {
    let declaration = Declaration::new(Latency::ZERO)
        .audio_input(ChannelMap::MONO)
        .audio_output(ChannelMap::MONO)
        .audio_mut(ChannelMap::MONO)
        .event_input()
        .event_output(FixedRate::ZERO)
        .event_mut(FixedRate::ZERO)
        .build()
        .unwrap();
    let [audio_in] = declaration.audio_inputs().indices().unwrap();
    let [audio_out] = declaration.audio_outputs().indices().unwrap();
    let [audio_mut] = declaration.audio_muts().indices().unwrap();
    let [event_in] = declaration.event_inputs().indices().unwrap();
    let [event_out] = declaration.event_outputs().indices().unwrap();
    let [event_mut] = declaration.event_muts().indices().unwrap();
    assert_eq!(AudioSource::from(audio_out), AudioSource::Output(audio_out));
    assert_eq!(AudioSource::from(audio_mut), AudioSource::Mut(audio_mut));
    assert_eq!(AudioSink::from(audio_in), AudioSink::Input(audio_in));
    assert_eq!(AudioSink::from(audio_mut), AudioSink::Mut(audio_mut));
    assert_eq!(EventSource::from(event_out), EventSource::Output(event_out));
    assert_eq!(EventSource::from(event_mut), EventSource::Mut(event_mut));
    assert_eq!(EventSink::from(event_in), EventSink::Input(event_in));
    assert_eq!(EventSink::from(event_mut), EventSink::Mut(event_mut));
    assert_eq!(AudioSource::from(audio_mut).to_string(), "in-place audio 0");
    assert_eq!(EventSink::from(event_in).to_string(), "event input 0");
}
