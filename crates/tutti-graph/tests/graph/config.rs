//! The render settings a graph is built with.

use std::sync::{Arc, Mutex};

use crate::rig::max_block;
use tutti_graph::{
    Declaration, Graph, Io, Node, NodeKey, PrepareContext, PrepareError, Processor, RenderMode,
    SampleRate,
};

#[test]
fn a_graph_is_built_with_the_default_settings_unless_told_otherwise() {
    let parts = Graph::<f32>::builder().workers(0).build().unwrap();
    let config = parts.graph.config();
    assert_eq!(config.sample_rate(), SampleRate::HZ_48000);
    assert_eq!(config.max_block().get(), 512);
    assert_eq!(config.mode(), RenderMode::Realtime);

    let parts = Graph::<f32>::builder()
        .sample_rate(SampleRate::HZ_44100)
        .max_block(max_block(96))
        .mode(RenderMode::Offline)
        .workers(0)
        .build()
        .unwrap();
    let config = parts.graph.config();
    assert_eq!(config.sample_rate(), SampleRate::HZ_44100);
    assert_eq!(config.max_block().get(), 96);
    assert_eq!(config.mode(), RenderMode::Offline);
}

/// Notes the keys that its `prepare` sees: its own, and the one of a node prepared inside it.
struct KeyNoter(Arc<Mutex<Vec<Option<u64>>>>);

struct Idle;

impl Processor<f32> for Idle {
    fn process(&mut self, _: &mut Io<'_, '_, f32>) {}
}

impl Node<f32> for KeyNoter {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        let config = *cx.config();
        let outer = cx.key();
        let inner = cx.scope(&config, |cx| cx.key());
        self.0.lock().unwrap().extend([outer, inner]);
        Ok((Declaration::new(), Box::new(Idle)))
    }
}

#[test]
fn a_node_is_prepared_with_the_number_of_its_key_and_so_is_one_prepared_inside() {
    let mut parts = Graph::<f32>::builder().workers(0).build().unwrap();
    let keys = Arc::new(Mutex::new(Vec::new()));
    for key in [7, 3] {
        parts
            .graph
            .add(NodeKey::new(key), KeyNoter(Arc::clone(&keys)))
            .unwrap();
    }
    assert_eq!(*keys.lock().unwrap(), [Some(7), Some(7), Some(3), Some(3)]);
}
