//! [`Carried`]: the rates of earlier plans whose events may still be in a window or a line.

use tutti_graph_node::EventSource;
use tutti_graph_node::Rate;
use tutti_graph_spec::{NodeKey, Plan, Port, RateFloors, Topology};
use tutti_rt_seqlock::Generation;
use tutti_units::Samples;

/// An event source of a plan: its push limit and the length of its line.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Source {
    port: Port<EventSource>,
    rate: Rate,
    length: Samples,
}

/// Every event source of `plan`, a plan of `topology`.
pub(crate) fn sources(topology: &Topology, plan: &Plan) -> Vec<Source> {
    let lines = plan.event_lines();
    let keys: Vec<NodeKey> = topology.node_keys().collect();
    keys.into_iter()
        .flat_map(|node| {
            plan.push_limits(node).map(move |(source, rate)| {
                let port = Port::new(node, source);
                let length = lines.get(port).map_or(Samples::ZERO, |line| line.length);
                Source { port, rate, length }
            })
        })
        .collect()
}

/// Until when a carried rate stays a floor.
#[derive(Clone, Copy, Debug)]
enum Until {
    /// Not known yet: the plan that replaced the rate's plan is not seen adopted. Once it is, the
    /// floor lasts `hold` frames past the frame it was seen at.
    Adoption { generation: Generation, hold: u64 },
    /// The first frame at which no event of the rate's plan can be in a window or a line.
    Frame(u64),
}

/// The rates of earlier plans, each with its end (D80).
///
/// When a plan replaces another, each event source of the old plan keeps its push limit as a floor
/// until `s + max(ℓ, μ)`: `s` the frame the new plan was adopted at, `ℓ` the longer of the
/// source's lines in the two plans and `μ` the largest block. `s` is taken as the frames rendered
/// when the graph first sees the new plan adopted, which is never before the adoption, so a floor
/// ends no earlier than it must.
#[derive(Debug, Default)]
pub(crate) struct Carried {
    rates: Vec<(Port<EventSource>, Rate, Until)>,
}

impl Carried {
    /// Starts the floors of `old`, the sources of the plan that `new`, sent as `generation`,
    /// replaces, for blocks of at most `largest` frames.
    pub(crate) fn carry(
        &mut self,
        old: &[Source],
        new: &Plan,
        generation: Generation,
        largest: Samples,
    ) {
        let lines = new.event_lines();
        for source in old {
            let length = lines
                .get(source.port)
                .map_or(source.length, |line| line.length.max(source.length));
            let hold = length.max(largest).get() as u64;
            self.rates.push((
                source.port,
                source.rate,
                Until::Adoption { generation, hold },
            ));
        }
    }

    /// Fixes the end of each floor whose replacing plan `adopted` has reached, `frames` being the
    /// frames rendered when the adoption was seen.
    pub(crate) fn observe(&mut self, adopted: Generation, frames: u64) {
        for (_, _, until) in &mut self.rates {
            if let Until::Adoption { generation, hold } = *until
                && adopted.has_reached(generation)
            {
                *until = Until::Frame(frames.saturating_add(hold));
            }
        }
    }

    /// Drops every floor that ended by `frames`, and returns the largest of the others per source,
    /// with the rates of `running`, the sources of the plan the next one replaces: its events are
    /// in its windows and lines now.
    pub(crate) fn floors(&mut self, frames: u64, running: &[Source]) -> RateFloors {
        self.rates
            .retain(|(_, _, until)| !matches!(*until, Until::Frame(end) if frames >= end));
        let carried = self.rates.iter().map(|&(port, rate, _)| (port, rate));
        let running = running.iter().map(|source| (source.port, source.rate));
        let mut floors = RateFloors::new();
        for (port, rate) in carried.chain(running) {
            if rate > floors.get(port) {
                floors.set(port, rate);
            }
        }
        floors
    }
}
