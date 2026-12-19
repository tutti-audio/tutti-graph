//! Clustering: maximal chains.

use crate::strategy::Cluster;
use crate::tasks::GroupEdges;

/// The tasks are the maximal chains of the dataflow graph (D51): an edge from `u` to `v` is contracted when `u` has
/// one edge out and `v` one edge in. The chains depend on the shape of the graph alone, never on the weights.
#[derive(Clone, Copy, Debug, Default)]
pub struct MaximalChains;

impl Cluster for MaximalChains {
    fn chains(&self, edges: &GroupEdges) -> Vec<Vec<usize>> {
        let groups = edges.feeders.len();
        let mut next_in_chain = vec![usize::MAX; groups];
        let mut has_previous = vec![false; groups];
        for (v, feeders) in edges.feeders.iter().enumerate() {
            if feeders.len() == 1 {
                let u = feeders[0];
                if edges.out_degree[u] == 1 {
                    next_in_chain[u] = v;
                    has_previous[v] = true;
                }
            }
        }
        let mut chains = Vec::new();
        for head in (0..groups).filter(|&group| !has_previous[group]) {
            let mut chain = vec![head];
            let mut current = head;
            while next_in_chain[current] != usize::MAX {
                current = next_in_chain[current];
                chain.push(current);
            }
            chains.push(chain);
        }
        chains
    }
}
