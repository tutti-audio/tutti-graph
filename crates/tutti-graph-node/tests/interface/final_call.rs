//! The default `Processor::end`, and the releases of a final call, on the rig.

use crate::config;
use tutti_buffers::ChannelMap;
use tutti_events::Timed;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, Declaration, FixedRate, Io, Node, OutputFrame, PrepareContext,
    PrepareError, Processor, RenderMode,
};
use tutti_ump::Ump;
use tutti_units::{Frame, Samples};

/// An output, an in-place audio port and an in-place event port, and a final call it leaves to the
/// default.
struct Defaults;

/// Writes `1.0` and leaves its in-place ports as they are.
struct Writes(tutti_graph_node::AudioOutput);

impl Node<f32> for Defaults {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::STEREO);
        declaration.audio_in_place(ChannelMap::MONO);
        declaration.event_in_place(FixedRate::new(4).unwrap());
        declaration.set_final_call(FixedRate::ZERO);
        Ok((declaration, Box::new(Writes(out))))
    }
}

impl Processor<f32> for Writes {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let (_, mut outputs) = io.audio();
        for plane in outputs.get_mut(self.0).iter_mut() {
            plane.fill(1.0);
        }
    }
}

#[test]
fn the_default_final_call_writes_silence_and_leaves_no_event() {
    let mut rig = NodeRig::<f32>::prepare(&mut Defaults, config(RenderMode::Realtime)).unwrap();
    let [out] = rig.declaration().audio_outputs().indices().unwrap();
    let [audio] = rig.declaration().audio_in_places().indices().unwrap();
    let [events] = rig.declaration().event_in_places().indices().unwrap();
    rig.audio_in_place(audio).plane_mut(0).fill(0.5);
    rig.event_in_place(events)
        .events_mut(Samples::new(8))
        .push(Timed {
            offset: Samples::ZERO,
            value: Ump::from_words(&[0x2090_3c40]).unwrap(),
        })
        .unwrap();
    let at = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
    rig.end(Samples::new(8), at).unwrap();
    for channel in 0..2 {
        assert_eq!(rig.audio_output(out).plane(channel)[..8], [0.0; 8]);
    }
    assert_eq!(rig.audio_in_place(audio).plane(0)[..8], [0.0; 8]);
    assert!(rig.event_in_place(events).is_empty());
}
