//! The rest values of `Io::rest_audio`: their slots and their refusals.

use crate::config;
use tutti_buffers::ChannelMap;
use tutti_graph_node::testing::NodeRig;
use tutti_graph_node::{
    Alignment, Arrival, AudioOutput, Declaration, Io, Node, OutputFrame, PortViews, PrepareContext,
    PrepareError, Processor, RenderMode, RestSlotsError,
};
use tutti_units::{Frame, Samples};

/// Names a rest value for the channel `self.0` of a stereo output.
struct Names(usize);
struct NamesProcessor(usize, AudioOutput);

impl Node<f32> for Names {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut declaration = Declaration::new();
        let out = declaration.audio_output(ChannelMap::STEREO);
        Ok((declaration, Box::new(NamesProcessor(self.0, out))))
    }
}

impl Processor<f32> for NamesProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.rest_audio(self.1, self.0, 1.0);
    }
}

#[test]
#[should_panic(expected = "channel 2 of a port of 2 channels")]
fn a_rest_value_for_a_channel_past_the_ports_width_is_refused_by_name() {
    let mut rig = NodeRig::<f32>::prepare(&mut Names(2), config(RenderMode::Realtime)).unwrap();
    let at = OutputFrame::new(Frame::ZERO, Alignment::ZERO, Arrival::ZERO);
    let _ = rig.run(Samples::new(8), at);
    // The rig runs the node under a fuse, which keeps the panic's message.
    panic!("{}", rig.panic_message().unwrap_or("no panic"));
}

#[test]
fn a_table_takes_one_rest_slot_for_each_channel() {
    let mut left = [0.0f32; 8];
    let mut slots = [0.0f32; 2];
    let mut short = [0.0f32; 1];
    let mut views = PortViews::new();
    views
        .push_audio_output(tutti_buffers::PlanesMut::mono(&mut left))
        .unwrap();
    assert_eq!(
        views.set_rest_slots(&mut slots),
        Err(RestSlotsError {
            channels: 1,
            slots: 2
        })
    );
    assert_eq!(views.set_rest_slots(&mut short), Ok(()));
}
