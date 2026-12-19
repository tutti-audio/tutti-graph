//! [`Wires`]: the event wires of the plan last sent, and the retired wires whose events may still be
//! in the graph.

use std::collections::BTreeMap;
use tutti_graph_node::{EventSink, EventSource, Rate};
use tutti_graph_spec::{Lifetimes, NodeKey, Plan, Port, RetiredWire, Site, Topology, Wire};
use tutti_rt_seqlock::Generation;
use tutti_units::Samples;

/// A node as the graph added it: its key and the number of its add. A node removed and added again
/// under its key is another node.
pub(crate) type Added = BTreeMap<NodeKey, u64>;

/// A connected event wire of the plan last sent.
#[derive(Clone, Copy, Debug)]
struct Connected {
    from: Port<EventSource>,
    to: Port<EventSink>,
    /// The adds of its source's node and of its sink's node.
    nodes: (u64, u64),
    length: Samples,
    /// The rate of its source in that plan: the most events its sink got over it in a window.
    rate: Rate,
    since: Generation,
}

/// A retired wire, with the frame from which none of its events can be in the graph.
#[derive(Clone, Copy, Debug)]
struct Retiring {
    wire: RetiredWire,
    /// The add of its sink's node: once that node goes, so does the wire.
    sink: u64,
    /// The first plan without the wire, until the graph sees it adopted.
    replaced_by: Generation,
    /// The frames rendered when the graph first saw that plan adopted: no earlier than the
    /// adoption.
    adopted_at: Option<u64>,
    /// The longest path after its sink, of event-wire lengths and node latencies, in any plan since
    /// the last one that had the wire.
    down: usize,
    /// The frame from which no event of the wire, or made from one, is in a line or a window: 0
    /// until `adopted_at` is known.
    end: u64,
}

/// The event wires of the plan last sent, and the retired wires.
///
/// A wire retires when a plan no longer has it as it was: disconnected, its length changed, or one
/// of its nodes removed or added again. It delivers the events sent over it until then, and its
/// rate counts at its sink, until `s + L + ℓ + D + μ`: `s` the frame the plan without it was
/// adopted at, `L` its sink's latency, `ℓ` its length, `D` the longest path after the sink of line
/// lengths and latencies in the last plan that had it and every plan since, and `μ` the largest
/// block. A wire whose sink is removed leaves at once: nothing reads it.
#[derive(Debug, Default)]
pub(crate) struct Wires {
    connected: Vec<Connected>,
    retiring: Vec<Retiring>,
    /// The longest path after each node in the plan last sent.
    down: BTreeMap<NodeKey, usize>,
}

/// The wires of the plan to send, made by [`Wires::next`]: kept apart until the plan is sent.
pub(crate) struct Next {
    lifetimes: Lifetimes,
    connected: Vec<Connected>,
    retiring: Vec<Retiring>,
    down: BTreeMap<NodeKey, usize>,
}

impl Next {
    /// What the plan is compiled with.
    pub(crate) const fn lifetimes(&self) -> &Lifetimes {
        &self.lifetimes
    }
}

impl Wires {
    /// Fixes the adoption frame of each retired wire whose replacing plan `adopted` has reached,
    /// `frames` being the frames rendered when the adoption was seen.
    pub(crate) fn observe(&mut self, adopted: Generation, frames: u64) {
        for retiring in &mut self.retiring {
            if retiring.adopted_at.is_none() && adopted.has_reached(retiring.replaced_by) {
                retiring.adopted_at = Some(frames);
            }
        }
    }

    /// The wires of the plan of `generation` over `topology`, whose nodes are `added`, at `frames`
    /// rendered, for blocks of at most `largest` frames. The plan last sent is `last`.
    pub(crate) fn next(
        &self,
        topology: &Topology,
        added: &Added,
        last: Generation,
        generation: Generation,
        frames: u64,
        largest: Samples,
    ) -> Next {
        let timing = topology.timing();
        let length = |wire: Wire| timing.slack(Site::Wire(wire)).unwrap_or(Samples::ZERO);
        let down = down(topology, &length);
        let latency = |node: NodeKey| {
            topology
                .declaration(node)
                .map_or(0, |declaration| declaration.latency().get().get())
        };
        let mut retiring: Vec<Retiring> = Vec::new();
        for old in &self.retiring {
            let mut old = *old;
            let node = old.wire.to().node;
            if added.get(&node) != Some(&old.sink) {
                continue;
            }
            old.down = old.down.max(down.get(&node).copied().unwrap_or(0));
            if let Some(start) = old.adopted_at {
                let end = start
                    .saturating_add(as_u64(latency(node)))
                    .saturating_add(as_u64(old.wire.length().get()))
                    .saturating_add(as_u64(old.down))
                    .saturating_add(as_u64(largest.get()));
                old.end = old.end.max(end);
                if frames >= old.end {
                    continue;
                }
            }
            retiring.push(old);
        }
        let mut kept: BTreeMap<(Port<EventSource>, Port<EventSink>), Generation> = BTreeMap::new();
        for wire in &self.connected {
            let same = Wire::Event {
                from: wire.from,
                to: wire.to,
            };
            let nodes = (added.get(&wire.from.node), added.get(&wire.to.node));
            if topology.contains_wire(same)
                && nodes == (Some(&wire.nodes.0), Some(&wire.nodes.1))
                && length(same) == wire.length
            {
                kept.insert((wire.from, wire.to), wire.since);
            } else if nodes.1 == Some(&wire.nodes.1) {
                retiring.push(Retiring {
                    wire: RetiredWire::new(
                        wire.from,
                        wire.to,
                        wire.length,
                        wire.rate,
                        Some(wire.since),
                        last,
                    ),
                    sink: wire.nodes.1,
                    replaced_by: generation,
                    adopted_at: None,
                    down: [&self.down, &down]
                        .into_iter()
                        .filter_map(|down| down.get(&wire.to.node).copied())
                        .max()
                        .unwrap_or(0),
                    end: 0,
                });
            }
        }
        let mut lifetimes = Lifetimes::new();
        let mut connected = Vec::new();
        for wire in topology.wires() {
            let Wire::Event { from, to } = wire else {
                continue;
            };
            let since = kept.get(&(from, to)).copied().unwrap_or(generation);
            lifetimes.set_since(from, to, since);
            connected.push(Connected {
                from,
                to,
                nodes: (
                    added.get(&from.node).copied().unwrap_or(0),
                    added.get(&to.node).copied().unwrap_or(0),
                ),
                length: length(wire),
                rate: Rate::ZERO,
                since,
            });
        }
        for retiring in &retiring {
            lifetimes.retire(retiring.wire);
        }
        Next {
            lifetimes,
            connected,
            retiring,
            down,
        }
    }

    /// Takes the wires of `next` once its plan, `plan`, is sent.
    pub(crate) fn sent(&mut self, mut next: Next, plan: &Plan) {
        for wire in &mut next.connected {
            wire.rate = plan.event_rate(wire.from).unwrap_or(Rate::ZERO);
        }
        self.connected = next.connected;
        self.retiring = next.retiring;
        self.down = next.down;
    }
}

/// For each node of `topology`, the longest path after it of event wires and nodes: each wire's
/// `length` and the latency of the node it ends at.
fn down(topology: &Topology, length: &impl Fn(Wire) -> Samples) -> BTreeMap<NodeKey, usize> {
    let mut down: BTreeMap<NodeKey, usize> = BTreeMap::new();
    let wires: Vec<(Wire, NodeKey, NodeKey)> = topology
        .wires()
        .filter_map(|wire| match wire {
            Wire::Event { from, to } => Some((wire, from.node, to.node)),
            Wire::Audio { .. } => None,
        })
        .collect();
    for node in topology.order().into_iter().rev() {
        let longest = wires
            .iter()
            .filter(|&&(_, from, _)| from == node)
            .map(|&(wire, _, to)| {
                let latency = topology
                    .declaration(to)
                    .map_or(0, |declaration| declaration.latency().get().get());
                length(wire)
                    .get()
                    .saturating_add(latency)
                    .saturating_add(down.get(&to).copied().unwrap_or(0))
            })
            .max()
            .unwrap_or(0);
        down.insert(node, longest);
    }
    down
}

/// A frame count as a `u64`; one past `u64::MAX` frames is never rendered.
fn as_u64(frames: usize) -> u64 {
    u64::try_from(frames).unwrap_or(u64::MAX)
}
