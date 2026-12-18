//! Check 4: every arrival, delay length and the alignment equal what the `Graph` gives.

use super::VerifyError;
use crate::graph::Graph;
use crate::plan::Draft;
use crate::program::TaskId;
use crate::program::{DelaySite, Operation, OperationId};
use crate::wire::{NodeKey, Wire};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// The time the `Graph`'s declarations and wires give, by the verifier's own longest path.
///
/// It reads the graph through `nodes`, `outputs` and `wires` only: it shares no code with
/// `Graph::arrivals`, which the compiler's timing is built from.
struct Times {
    /// The latency of each node and output, in frames.
    latency: BTreeMap<NodeKey, usize>,
    /// The arrival `a(n)` of each node and output: zero with no wire in, else the largest
    /// `a(source) + latency(source)` over the wires in.
    arrival: BTreeMap<NodeKey, usize>,
    /// The alignment `A`: the largest arrival over the outputs.
    alignment: usize,
    /// The delays the graph needs: each site with a positive slack, and the length of the slack. A
    /// wire needs one when `a(to) - (a(from) + latency(from))` is positive; an output with a wire
    /// into it needs one when `A - a(output)` is positive.
    needed: BTreeMap<DelaySite, usize>,
}

/// The node a wire leaves and the node it enters.
const fn ends(wire: Wire) -> (NodeKey, NodeKey) {
    match wire {
        Wire::Audio { from, to } => (from.node, to.node),
        Wire::Event { from, to } => (from.node, to.node),
    }
}

impl Times {
    /// The latencies, arrivals and alignment of `graph`, by a longest path over its wires in
    /// topological order (Kahn). A `Graph` has no cycle, so every key is reached.
    fn of(graph: &Graph) -> Self {
        let latency: BTreeMap<NodeKey, usize> = graph
            .nodes()
            .chain(graph.outputs())
            .map(|(key, declaration)| (key, declaration.latency().samples().get()))
            .collect();
        let mut arrival: BTreeMap<NodeKey, usize> = latency.keys().map(|&key| (key, 0)).collect();
        let mut pending: BTreeMap<NodeKey, usize> = arrival.clone();
        let mut leaving: BTreeMap<NodeKey, Vec<NodeKey>> = BTreeMap::new();
        for wire in graph.wires() {
            let (from, to) = ends(wire);
            leaving.entry(from).or_default().push(to);
            *pending.entry(to).or_default() += 1;
        }
        let mut ready: VecDeque<NodeKey> = pending
            .iter()
            .filter(|&(_, &waiting)| waiting == 0)
            .map(|(&key, _)| key)
            .collect();
        while let Some(from) = ready.pop_front() {
            let through = arrival[&from].saturating_add(latency[&from]);
            for &to in leaving.get(&from).map_or(&[][..], Vec::as_slice) {
                let slot = arrival.entry(to).or_default();
                *slot = (*slot).max(through);
                let waiting = pending.entry(to).or_default();
                *waiting -= 1;
                if *waiting == 0 {
                    ready.push_back(to);
                }
            }
        }
        let alignment = graph
            .outputs()
            .map(|(key, _)| arrival[&key])
            .max()
            .unwrap_or(0);
        let mut times = Self {
            latency,
            arrival,
            alignment,
            needed: BTreeMap::new(),
        };
        for wire in graph.wires() {
            let mut sites = vec![DelaySite::Wire(wire)];
            if let Wire::Audio { to, .. } = wire
                && graph.is_output(to.node)
            {
                sites.push(DelaySite::Output(to));
            }
            for site in sites {
                if let Some(slack) = times.delay(site).filter(|&slack| slack > 0) {
                    times.needed.insert(site, slack);
                }
            }
        }
        times
    }

    /// The length a delay at `site` has: the frames that bring the wire's source to its sink's
    /// arrival, or those that bring an output to the alignment. `None` if the site names a key the
    /// `Graph` lacks, which check 1 refuses first.
    fn delay(&self, site: DelaySite) -> Option<usize> {
        match site {
            DelaySite::Wire(wire) => {
                let (from, to) = ends(wire);
                let reached = self.arrival.get(&from)? + self.latency.get(&from)?;
                Some(self.arrival.get(&to)?.saturating_sub(reached))
            }
            DelaySite::Output(port) => Some(
                self.alignment
                    .saturating_sub(*self.arrival.get(&port.node)?),
            ),
        }
    }
}

/// Check 4: each `Process::arrival` is its node's arrival, each delay's length is the one its site
/// needs, and the draft's alignment is the largest arrival over the outputs. The delay bound
/// follows: no length passes `MAX_LATENCY`, since no arrival of a `Graph` does.
///
/// A site with a positive slack has exactly one delay op (check 1 refuses two) and a site with no
/// slack has none. This does not prove that each port reads the value its wires name.
pub(super) fn check_timing(graph: &Graph, draft: &Draft) -> Result<(), VerifyError> {
    let times = Times::of(graph);
    let mut present = BTreeSet::new();
    for (t, task) in draft.program.tasks.iter().enumerate() {
        for (index, op) in task.operations.iter().enumerate() {
            let at = OperationId {
                task: TaskId::new(u32::try_from(t).unwrap_or(u32::MAX)),
                index,
            };
            match op {
                Operation::Process(p) => {
                    let found = p.arrival.get().get();
                    if let Some(&expected) = times.arrival.get(&p.node)
                        && found != expected
                    {
                        return Err(VerifyError::ProcessArrival {
                            at,
                            node: p.node,
                            expected,
                            found,
                        });
                    }
                }
                Operation::DelayAudio(d) => {
                    check_length(&times, d.site, d.length.get(), at)?;
                    present.insert(d.site);
                }
                Operation::DelayEvents(d) => {
                    check_length(&times, d.site, d.length.get(), at)?;
                    present.insert(d.site);
                }
                Operation::SumAudio(_) | Operation::SumEvents(_) => {}
            }
        }
    }
    let found = draft.alignment.get().get();
    if found != times.alignment {
        return Err(VerifyError::OutputAlignment {
            expected: times.alignment,
            found,
        });
    }
    match times
        .needed
        .iter()
        .find(|(site, _)| !present.contains(*site))
    {
        Some((&site, &length)) => Err(VerifyError::MissingDelay { site, length }),
        None => Ok(()),
    }
}

/// Checks that the delay op `at` has the length its `site` needs.
fn check_length(
    times: &Times,
    site: DelaySite,
    found: usize,
    at: OperationId,
) -> Result<(), VerifyError> {
    match times.delay(site) {
        Some(expected) if expected != found => Err(VerifyError::DelayLength {
            at,
            expected,
            found,
        }),
        Some(0) => Err(VerifyError::UnneededDelay { at, site }),
        _ => Ok(()),
    }
}
