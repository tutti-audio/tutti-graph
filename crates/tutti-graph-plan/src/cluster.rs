//! Clustering: maximal chains.

use crate::lower::GroupId;
use crate::strategy::Cluster;
use crate::tasks::GroupEdges;

/// The tasks are the maximal chains of the dataflow graph: an edge from `u` to `v` is contracted when `u` has
/// one edge out and `v` one edge in. The chains depend on the shape of the graph alone, never on the weights.
#[derive(Clone, Copy, Debug, Default)]
pub struct MaximalChains;

impl Cluster for MaximalChains {
    fn chains(&self, edges: &GroupEdges) -> Vec<Vec<GroupId>> {
        let groups = edges.feeders.len();
        let mut next_in_chain: Vec<Option<GroupId>> = vec![None; groups];
        let mut has_previous = vec![false; groups];
        for (v, feeders) in edges.feeders.iter().enumerate() {
            if let [u] = feeders[..]
                && edges.out_degree[u.index()] == 1
            {
                next_in_chain[u.index()] = Some(GroupId::new(v));
                has_previous[v] = true;
            }
        }
        let mut chains = Vec::new();
        for head in (0..groups).filter(|&group| !has_previous[group]) {
            let mut current = GroupId::new(head);
            let mut chain = vec![current];
            while let Some(next) = next_in_chain[current.index()] {
                current = next;
                chain.push(current);
            }
            chains.push(chain);
        }
        chains
    }
}
