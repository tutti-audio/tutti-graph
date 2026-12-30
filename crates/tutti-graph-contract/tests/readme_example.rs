//! The test the README shows.

use tutti_graph_contract::{Counting, Instance, LatencyBy, Shape, check_node};
use tutti_graph_node::tutti_buffers::ChannelMap;
use tutti_graph_node::{
    AudioInput, AudioOutput, Declaration, Io, Node, PrepareContext, PrepareError, Processor,
};

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Half the level.
struct Gain;

struct GainProcessor {
    input: AudioInput,
    output: AudioOutput,
}

impl Node<f32> for Gain {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let input = ports.audio_input(ChannelMap::MONO);
        let output = ports.audio_output(ChannelMap::MONO);
        Ok((ports, Box::new(GainProcessor { input, output })))
    }
}

impl Processor<f32> for GainProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let mut block = io.audio_block(self.input, self.output);
        let (input, mut output) = block.split();
        for (y, x) in output.plane_mut(0).iter_mut().zip(input.plane(0)) {
            *y = x * 0.5;
        }
    }
}

#[test]
fn my_gain_keeps_the_rules() {
    // One audio input that carries sound, and no control input.
    let shape = Shape {
        signals: 1,
        controls: 0,
    };
    let report = check_node(shape, LatencyBy::Onset, || Instance::new(Gain))
        .run()
        .unwrap_or_else(|failure| panic!("{failure}"));
    println!("{report:?}");
}
