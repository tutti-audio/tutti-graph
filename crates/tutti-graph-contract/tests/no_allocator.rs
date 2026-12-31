//! A test binary that did not install the counting allocator: the checks that count say so, and
//! do not pass.

use tutti_buffers::ChannelMap;
use tutti_graph_contract::{
    Failure, Instance, Release, Shape, process_does_not_allocate, removal_ends_what_it_started,
};
use tutti_graph_node::{
    Declaration, Io, Node, PrepareContext, PrepareError, Processor, RenderConfig,
};

struct Silent;

struct SilentProcessor(tutti_graph_node::AudioOutput);

impl Node<f32> for Silent {
    fn prepare(
        &mut self,
        _: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let mut ports = Declaration::new();
        let out = ports.audio_output(ChannelMap::MONO);
        Ok((ports, Box::new(SilentProcessor(out))))
    }
}

impl Processor<f32> for SilentProcessor {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        io.audio_output(self.0).silence();
    }
}

#[test]
fn the_allocation_check_refuses_to_pass_without_its_allocator() {
    let shape = Shape::new(0, 0);
    let failure = process_does_not_allocate(
        || Instance::<f32>::new(Silent),
        shape,
        RenderConfig::default(),
    )
    .expect_err("nothing counts");
    assert!(
        matches!(failure, Failure::AllocatorNotInstalled),
        "{failure:?}"
    );
}

#[test]
fn the_removal_check_refuses_to_pass_without_its_allocator() {
    let release = Release::Nothing("it sends nothing");
    let failure =
        removal_ends_what_it_started(|| Box::new(Silent), &release, 2).expect_err("nothing counts");
    assert!(
        matches!(failure, Failure::AllocatorNotInstalled),
        "{failure:?}"
    );
}
