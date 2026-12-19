//! The schedule is the task graph: a node runs after every node wired into it has finished the block.

use crate::rig::{BLOCK, FnProcessor, Rig, declare};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use tutti_buffers::ChannelMap;
use tutti_graph_node::{AudioInput, AudioOutput, Io};
use tutti_graph_spec::Port;

/// The block each node has last finished, by key.
type Done = BTreeMap<u64, Arc<AtomicU64>>;

/// Adds a mono node under `key` that, in the block `n` it is called for, counts a violation for each of `preds`
/// that has not finished block `n`, then works for a while so that a node wrongly run beside it would see it
/// unfinished, then marks block `n` finished. A node with no `preds` is a source.
fn stage(
    rig: &mut Rig,
    key: u64,
    preds: &[u64],
    done: &Done,
    violations: &Arc<AtomicUsize>,
) -> (Option<Port<AudioInput>>, Port<AudioOutput>) {
    let mut builder = declare().audio_output(ChannelMap::MONO);
    if !preds.is_empty() {
        builder = builder.audio_input(ChannelMap::MONO);
    }
    let declaration = builder.build().unwrap();
    let [out] = declaration.audio_outputs().indices().unwrap();
    let input = declaration.audio_inputs().indices::<1>().ok();
    let mine = Arc::clone(&done[&key]);
    let before: Vec<Arc<AtomicU64>> = preds.iter().map(|p| Arc::clone(&done[p])).collect();
    let violations = Arc::clone(violations);
    let mut block = 0u64;
    let node = rig.add(
        key,
        declaration,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            block += 1;
            for pred in &before {
                if pred.load(Ordering::Acquire) != block {
                    violations.fetch_add(1, Ordering::Relaxed);
                }
            }
            let mut sum = 0u64;
            for i in 0..20_000u64 {
                sum = std::hint::black_box(sum.wrapping_add(i));
            }
            std::hint::black_box(sum);
            let (_, mut outputs) = io.audio();
            outputs.get_mut(out).plane_mut(0).fill(0.0);
            mine.store(block, Ordering::Release);
        }),
    );
    (
        input.map(|[input]| Port::new(node, input)),
        Port::new(node, out),
    )
}

#[test]
fn a_node_runs_after_every_node_wired_into_it_has_finished_the_block_at_any_participant_count() {
    const BLOCKS: u64 = 200;
    // A source feeds four nodes, which feed one node, which feeds four more that reach the output.
    let edges: Vec<(u64, u64)> = [1..=1u64, 2..=5, 6..=6, 7..=10]
        .windows(2)
        .flat_map(|layers| {
            layers[0]
                .clone()
                .flat_map(|from| layers[1].clone().map(move |to| (from, to)))
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(edges.len(), 4 + 4 + 4);
    for workers in [0, 1, 3] {
        let mut rig = Rig::new(workers);
        let done: Done = (1..=10)
            .map(|key| (key, Arc::new(AtomicU64::new(0))))
            .collect();
        let violations = Arc::new(AtomicUsize::new(0));
        let mut ports = BTreeMap::new();
        for key in 1..=10u64 {
            let preds: Vec<u64> = edges
                .iter()
                .filter(|&&(_, to)| to == key)
                .map(|&(from, _)| from)
                .collect();
            ports.insert(key, stage(&mut rig, key, &preds, &done, &violations));
        }
        for &(from, to) in &edges {
            rig.audio(ports[&from].1, ports[&to].0.unwrap());
        }
        let output = rig.output(99, ChannelMap::MONO);
        for key in 7..=10 {
            rig.audio(ports[&key].1, output);
        }
        rig.commit();
        for _ in 0..BLOCKS {
            rig.render(BLOCK);
        }
        assert_eq!(violations.load(Ordering::Relaxed), 0, "{workers} workers");
        for (key, last) in &done {
            assert_eq!(
                last.load(Ordering::Acquire),
                BLOCKS,
                "node {key}, {workers} workers"
            );
        }
    }
}
