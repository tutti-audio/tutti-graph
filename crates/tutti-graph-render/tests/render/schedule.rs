//! The schedule is the task graph: a node runs after every node wired into it has finished the block.

use crate::rig::{BLOCK, FnProcessor, Rig, empty_declaration};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use tutti_buffers::ChannelMap;
use tutti_graph_node::{AudioInput, AudioOutput, Io};
use tutti_graph_spec::Port;

/// The block each node has last finished, by key.
type Done = BTreeMap<u64, Arc<AtomicU64>>;

/// Adds a mono node under `key` that, in the block `n` it is called for, counts a violation for each of `predecessors`
/// that has not finished block `n`, then works for a while so that a node wrongly run beside it would see it
/// unfinished, then marks block `n` finished. A node with no `predecessors` is a source.
fn add_checking_node(
    rig: &mut Rig,
    key: u64,
    predecessors: &[u64],
    done: &Done,
    violations: &Arc<AtomicUsize>,
) -> (Option<Port<AudioInput>>, Port<AudioOutput>) {
    let mut builder = empty_declaration();
    let out = builder.audio_output(ChannelMap::MONO);
    let input = (!predecessors.is_empty()).then(|| builder.audio_input(ChannelMap::MONO));
    let mine = Arc::clone(&done[&key]);
    let before: Vec<Arc<AtomicU64>> = predecessors.iter().map(|p| Arc::clone(&done[p])).collect();
    let violations = Arc::clone(violations);
    let mut block = 0u64;
    let node = rig.add(
        key,
        builder,
        FnProcessor(move |io: &mut Io<'_, '_, f32>| {
            block += 1;
            for predecessor in &before {
                if predecessor.load(Ordering::Acquire) != block {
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
        input.map(|input| Port::new(node, input)),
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
            let predecessors: Vec<u64> = edges
                .iter()
                .filter(|&&(_, to)| to == key)
                .map(|&(from, _)| from)
                .collect();
            ports.insert(
                key,
                add_checking_node(&mut rig, key, &predecessors, &done, &violations),
            );
        }
        for &(from, to) in &edges {
            rig.connect_audio(ports[&from].1, ports[&to].0.unwrap());
        }
        let output = rig.output(99, ChannelMap::MONO);
        for key in 7..=10 {
            rig.connect_audio(ports[&key].1, output);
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
