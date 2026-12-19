//! [`Timing`]: when the input of each node arrives, and the delay each wire and output needs.

use crate::wire::{NodeKey, Wire};
use std::collections::BTreeMap;
use tutti_graph_node::{Alignment, Arrival};
use tutti_units::{Latency, Samples};

/// The arrival after a node of arrival `arrival` and latency `latency`.
///
/// The one sum of frames along a path: an arrival is a sum of latencies in `u64`, and a latency is at
/// most `2^32 − 1` frames, so a path of fewer than `2^32` nodes cannot overflow.
pub(crate) const fn arrival_after(arrival: u64, latency: Latency) -> u64 {
    arrival + latency.get().get() as u64
}

/// A count of frames as a length, stopping at the largest `usize` on a target whose `usize` is
/// narrower than `u64`.
pub(crate) fn frames_to_samples(frames: u64) -> Samples {
    Samples::new(usize::try_from(frames).unwrap_or(usize::MAX))
}

/// Where a graph may need a delay: on a wire, or before an output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Site {
    /// The wire, between its source and its sink.
    Wire(Wire),
    /// The output, after the sum of its wires.
    Output(NodeKey),
}

/// When the input of each node and output arrives, and when the outputs line up.
///
/// Made by [`Topology::timing`](crate::Topology::timing). The *slack* of a site is the delay it needs so
/// that every path into a node, and every output, lines up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timing {
    arrival: BTreeMap<NodeKey, u64>,
    latency: BTreeMap<NodeKey, Latency>,
    alignment: u64,
}

impl Timing {
    pub(crate) fn new(
        arrival: BTreeMap<NodeKey, u64>,
        latency: BTreeMap<NodeKey, Latency>,
        alignment: u64,
    ) -> Self {
        Self {
            arrival,
            latency,
            alignment,
        }
    }

    /// The arrival of `node`, or `None` if the graph has no such node or output.
    #[must_use]
    pub fn arrival(&self, node: NodeKey) -> Option<Arrival> {
        self.arrival
            .get(&node)
            .map(|&frames| Arrival::new(frames_to_samples(frames)))
    }

    /// The arrival of every node and output, in key order.
    pub fn arrivals(&self) -> impl ExactSizeIterator<Item = (NodeKey, Arrival)> + '_ {
        self.arrival
            .iter()
            .map(|(&node, &frames)| (node, Arrival::new(frames_to_samples(frames))))
    }

    /// The largest arrival of an output: when every output lines up. Zero with no output.
    #[must_use]
    pub fn alignment(&self) -> Alignment {
        Alignment::new(frames_to_samples(self.alignment))
    }

    /// The delay `site` needs, or `None` if it names a node the graph lacks.
    ///
    /// On a wire it is the arrival of the sink's node less the arrival after the source's node; before
    /// an output it is the alignment less the output's arrival.
    #[must_use]
    pub fn slack(&self, site: Site) -> Option<Samples> {
        let frames = match site {
            Site::Wire(wire) => {
                let (source, target) = wire.endpoints();
                let after_source =
                    arrival_after(*self.arrival.get(&source)?, *self.latency.get(&source)?);
                self.arrival.get(&target)?.saturating_sub(after_source)
            }
            Site::Output(output) => self.alignment.saturating_sub(*self.arrival.get(&output)?),
        };
        Some(frames_to_samples(frames))
    }
}
