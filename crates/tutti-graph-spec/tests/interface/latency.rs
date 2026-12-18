//! A stated latency past `MAX_NODE_LATENCY` is refused, not clamped.

use crate::fixture::pass;
use tutti_buffers::ChannelMap;
use tutti_graph_node::Declaration;
use tutti_graph_spec::{CheckError, MAX_NODE_LATENCY, NodeKey, Spec};
use tutti_units::{Latency, Samples};

fn declaring(latency: Latency) -> Declaration {
    Declaration::new(latency)
        .audio_input(ChannelMap::MONO)
        .build()
        .unwrap()
}

#[test]
fn the_bound_is_ten_seconds_at_192_khz() {
    assert_eq!(MAX_NODE_LATENCY.samples(), Samples::new(1_920_000));
}

#[test]
fn a_latency_of_exactly_the_bound_is_added() {
    let mut spec = Spec::new(crate::fixture::config());
    let key = NodeKey::new(1);
    spec.add(key, declaring(MAX_NODE_LATENCY)).unwrap();
    assert_eq!(spec.declaration(key).unwrap().latency(), MAX_NODE_LATENCY);
}

#[test]
fn one_frame_past_the_bound_is_refused_naming_the_node_and_changes_nothing() {
    let mut spec = Spec::new(crate::fixture::config());
    spec.add(NodeKey::new(9), pass(ChannelMap::MONO).0).unwrap();
    let before = spec.clone();
    let over = Latency::new(Samples::new(MAX_NODE_LATENCY.samples().get() + 1));
    let key = NodeKey::new(1);
    let error = spec.add(key, declaring(over)).unwrap_err();
    assert_eq!(
        error,
        CheckError::Latency {
            node: key,
            latency: over
        }
    );
    assert_eq!(spec, before);
    // The key is free again: the refusal did not take it.
    spec.add(key, declaring(MAX_NODE_LATENCY)).unwrap();
}

#[test]
fn a_duplicate_key_is_reported_before_the_latency() {
    let mut spec = Spec::new(crate::fixture::config());
    let key = NodeKey::new(1);
    spec.add(key, pass(ChannelMap::MONO).0).unwrap();
    let over = Latency::new(Samples::new(MAX_NODE_LATENCY.samples().get() + 1));
    assert_eq!(
        spec.add(key, declaring(over)),
        Err(CheckError::DuplicateKey(key))
    );
}
