//! Check 4: every arrival, delay length and the alignment equal what the `Graph` gives.

use super::{VerifyError, program_operations};
use crate::graph::Graph;
use crate::plan::Draft;
use crate::program::{DelaySite, Operation, Program};
use crate::wire::{NodeKey, Port, Wire};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// The timing the `Graph`'s declarations and wires give, by the verifier's own longest path: the
/// latency and the arrival `a(n)` of each node and output, and the alignment `A`.
///
/// It reads the graph through `nodes`, `outputs`, `wires`, `audio_sources` and `is_output` only: it
/// shares no code with `Graph::arrivals`, which the compiler's timing is built from.
struct Timing {
    /// The latency of each node and output, in frames.
    latency: BTreeMap<NodeKey, usize>,
    /// The arrival `a(n)` of each node and output: zero with no wire in, else the largest
    /// `a(source) + latency(source)` over the wires in.
    arrival: BTreeMap<NodeKey, usize>,
    /// The alignment `A`: the largest arrival over the outputs.
    alignment: usize,
}

/// The node the wire `wire` leaves.
const fn source_node(wire: Wire) -> NodeKey {
    match wire {
        Wire::Audio { from, .. } => from.node,
        Wire::Event { from, .. } => from.node,
    }
}

/// The node the wire `wire` enters.
const fn target_node(wire: Wire) -> NodeKey {
    match wire {
        Wire::Audio { to, .. } => to.node,
        Wire::Event { to, .. } => to.node,
    }
}

impl Timing {
    /// The latencies, arrivals and alignment of `graph`, by a longest path over its wires in
    /// topological order (Kahn). A `Graph` has no cycle, so every key is reached.
    fn of(graph: &Graph) -> Self {
        let latency: BTreeMap<NodeKey, usize> = graph
            .nodes()
            .chain(graph.outputs())
            .map(|(node, declaration)| (node, declaration.latency().samples().get()))
            .collect();
        let mut arrival: BTreeMap<NodeKey, usize> = latency.keys().map(|&node| (node, 0)).collect();
        let mut wires_in_not_walked: BTreeMap<NodeKey, usize> = arrival.clone();
        let mut targets_of: BTreeMap<NodeKey, Vec<NodeKey>> = BTreeMap::new();
        for wire in graph.wires() {
            targets_of
                .entry(source_node(wire))
                .or_default()
                .push(target_node(wire));
            *wires_in_not_walked.entry(target_node(wire)).or_default() += 1;
        }
        let mut ready: VecDeque<NodeKey> = wires_in_not_walked
            .iter()
            .filter(|&(_, &wires_in)| wires_in == 0)
            .map(|(&node, _)| node)
            .collect();
        while let Some(source) = ready.pop_front() {
            let through_source = arrival[&source].saturating_add(latency[&source]);
            for &target in targets_of.get(&source).into_iter().flatten() {
                let target_arrival = arrival.entry(target).or_default();
                *target_arrival = (*target_arrival).max(through_source);
                let wires_in = wires_in_not_walked.entry(target).or_default();
                *wires_in -= 1;
                if *wires_in == 0 {
                    ready.push_back(target);
                }
            }
        }
        let alignment = graph
            .outputs()
            .map(|(output, _)| arrival[&output])
            .max()
            .unwrap_or(0);
        Self {
            latency,
            arrival,
            alignment,
        }
    }

    /// The length a delay at `site` has: the frames that bring the wire's source to its target's
    /// arrival, or those that bring an output to the alignment. `None` if the site names a key the
    /// `Graph` lacks, which check 1 refuses first.
    fn delay(&self, site: DelaySite) -> Option<usize> {
        match site {
            DelaySite::Wire(wire) => {
                let source = source_node(wire);
                let through_source = self.arrival.get(&source)? + self.latency.get(&source)?;
                let target_arrival = *self.arrival.get(&target_node(wire))?;
                Some(target_arrival.saturating_sub(through_source))
            }
            DelaySite::Output(port) => {
                let output_arrival = *self.arrival.get(&port.node)?;
                Some(self.alignment.saturating_sub(output_arrival))
            }
        }
    }
}

/// Check 4: each `Process::arrival` is its node's arrival, each delay's length is the one its site
/// needs, the draft's alignment is the largest arrival over the outputs, and every site that needs
/// a delay has one. The delay bound follows: no length passes `MAX_LATENCY`, since no arrival of a
/// `Graph` does.
///
/// A site with a positive slack has exactly one delay op (check 1 refuses two) and a site with no
/// slack has none. This does not prove that each port reads the value its wires name.
pub(super) fn check_timing(graph: &Graph, draft: &Draft) -> Result<(), VerifyError> {
    let timing = Timing::of(graph);
    check_every_process_arrival_is_its_nodes(&timing, &draft.program)?;
    check_every_delay_has_the_length_its_site_needs(&timing, &draft.program)?;
    check_the_alignment_is_the_largest_output_arrival(&timing, draft)?;
    check_every_site_that_needs_a_delay_has_one(graph, &timing, &draft.program)
}

/// Checks that each `Process` states the arrival of its node.
fn check_every_process_arrival_is_its_nodes(
    timing: &Timing,
    program: &Program,
) -> Result<(), VerifyError> {
    for item in program_operations(program) {
        let Operation::Process(process) = item.operation else {
            continue;
        };
        let found = process.arrival.get().get();
        if let Some(&expected) = timing.arrival.get(&process.node)
            && found != expected
        {
            return Err(VerifyError::ProcessArrival {
                at: item.id,
                node: process.node,
                expected,
                found,
            });
        }
    }
    Ok(())
}

/// Checks that each delay op has the length its site needs, and that no delay op is at a site that
/// needs none.
fn check_every_delay_has_the_length_its_site_needs(
    timing: &Timing,
    program: &Program,
) -> Result<(), VerifyError> {
    for item in program_operations(program) {
        let (site, found) = match item.operation {
            Operation::DelayAudio(delay) => (delay.site, delay.length.get()),
            Operation::DelayEvents(delay) => (delay.site, delay.length.get()),
            _ => continue,
        };
        let Some(expected) = timing.delay(site) else {
            continue;
        };
        if found != expected {
            return Err(VerifyError::DelayLength {
                at: item.id,
                expected,
                found,
            });
        }
        if expected == 0 {
            return Err(VerifyError::ExtraDelay { at: item.id, site });
        }
    }
    Ok(())
}

/// Checks that the draft's alignment is the largest arrival over the outputs.
fn check_the_alignment_is_the_largest_output_arrival(
    timing: &Timing,
    draft: &Draft,
) -> Result<(), VerifyError> {
    let found = draft.alignment.get().get();
    if found == timing.alignment {
        Ok(())
    } else {
        Err(VerifyError::OutputAlignment {
            expected: timing.alignment,
            found,
        })
    }
}

/// Checks that each wire whose slack is positive has a delay op at its site, and each output with a
/// wire into it whose slack is positive has one at its site.
fn check_every_site_that_needs_a_delay_has_one(
    graph: &Graph,
    timing: &Timing,
    program: &Program,
) -> Result<(), VerifyError> {
    let sites_with_a_delay: BTreeSet<DelaySite> = program_operations(program)
        .filter_map(|item| match item.operation {
            Operation::DelayAudio(delay) => Some(delay.site),
            Operation::DelayEvents(delay) => Some(delay.site),
            _ => None,
        })
        .collect();
    for wire in graph.wires() {
        check_site_has_a_delay_if_it_needs_one(timing, &sites_with_a_delay, DelaySite::Wire(wire))?;
    }
    for (output, declaration) in graph.outputs() {
        for (index, _) in declaration.audio_inputs().iter() {
            let port = Port::new(output, index);
            if graph.audio_sources(port).next().is_some() {
                check_site_has_a_delay_if_it_needs_one(
                    timing,
                    &sites_with_a_delay,
                    DelaySite::Output(port),
                )?;
            }
        }
    }
    Ok(())
}

/// Checks that `site` has a delay op if its slack is positive. `sites_with_a_delay` are the sites
/// that have one.
fn check_site_has_a_delay_if_it_needs_one(
    timing: &Timing,
    sites_with_a_delay: &BTreeSet<DelaySite>,
    site: DelaySite,
) -> Result<(), VerifyError> {
    match timing.delay(site) {
        Some(length) if length > 0 && !sites_with_a_delay.contains(&site) => {
            Err(VerifyError::MissingDelay { site, length })
        }
        _ => Ok(()),
    }
}
