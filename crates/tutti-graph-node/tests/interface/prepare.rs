//! `testing::prepare_alone` hands a node the config it was given, and gives back what the node
//! returns.

use arc_lend::{Collector, Publisher, Reader};
use tutti_buffers::{ChannelMap, MaxBlock};
use tutti_graph_node::testing::prepare_alone;
use tutti_graph_node::{
    Declaration, Io, Node, NodeKey, PrepareContext, PrepareError, Processor, RenderConfig,
    RenderMode, WorkError,
};
use tutti_units::{SampleRate, Samples};

/// A node that reads a published cell, and refuses a sample rate other than 44.1 kHz.
struct At44100(Publisher<u32>);

struct Reading(Reader<u32>);

impl Processor<f32> for Reading {
    fn process(&mut self, io: &mut Io<'_, '_, f32>) {
        let value = *self.0.lend();
        let (_, mut outputs) = io.audio();
        for (_, mut out) in outputs.iter_mut() {
            out.iter_mut().for_each(|plane| plane.fill(value as f32));
        }
    }
}

impl Node<f32> for At44100 {
    fn prepare(
        &mut self,
        cx: &mut PrepareContext<'_>,
    ) -> Result<(Declaration, Box<dyn Processor<f32>>), PrepareError> {
        if cx.config().sample_rate() != SampleRate::HZ_44100 {
            return Err(PrepareError::failed("another sample rate"));
        }
        let mut declaration = Declaration::new();
        declaration.audio_output(ChannelMap::MONO);
        Ok((declaration, Box::new(Reading(cx.reader(&self.0)))))
    }
}

#[test]
fn prepare_alone_hands_over_the_config_and_returns_what_the_node_does() {
    let config = |rate| {
        let block = MaxBlock::new(Samples::new(64)).unwrap();
        RenderConfig::new(rate, block, RenderMode::Realtime)
    };
    let mut node: Box<dyn Node<f32>> = Box::new(At44100(Publisher::new(1)));
    let (declaration, _processor) =
        prepare_alone(&mut *node, &config(SampleRate::HZ_44100)).expect("the node takes the rate");
    assert_eq!(declaration.audio_outputs().len(), 1);
    let refused = prepare_alone(&mut *node, &config(SampleRate::HZ_48000)).map(|_| ());
    assert!(matches!(refused, Err(PrepareError::Failed(_))));
}

#[test]
fn a_context_has_no_key_without_a_graph_and_scope_keeps_the_one_it_has() {
    let config = RenderConfig::default();
    let mut collector = Collector::new();

    let mut alone = PrepareContext::new(&config, &mut collector);
    assert_eq!(alone.key(), None);
    assert_eq!(alone.scope(&config, |cx| cx.key()), None);

    let mut keyed = PrepareContext::new(&config, &mut collector).with_key(NodeKey::new(9));
    assert_eq!(keyed.key(), Some(NodeKey::new(9)));
    assert_eq!(keyed.scope(&config, |cx| cx.key()), Some(NodeKey::new(9)));
    assert_eq!(keyed.key(), Some(NodeKey::new(9)));
}

#[test]
fn a_scope_reports_to_the_reporter_of_its_node() {
    let config = RenderConfig::default();
    let mut collector = Collector::new();
    let mut cx = PrepareContext::new(&config, &mut collector);
    assert!(cx.take_error_receiver().is_none(), "nobody asked");

    let inner = cx.scope(&config, |cx| cx.error_reporter());
    let outer = cx.error_reporter();
    let receiver = cx.take_error_receiver().expect("it was asked for");
    inner.report(WorkError::new("inner"));
    outer.report(WorkError::new("outer"));
    let errors: Vec<_> = receiver.take_errors().map(|e| e.to_string()).collect();
    assert_eq!(errors, ["inner", "outer"]);
    assert!(receiver.is_empty());

    assert!(!receiver.is_closed());
    drop((inner, outer));
    assert!(receiver.is_closed());
}
