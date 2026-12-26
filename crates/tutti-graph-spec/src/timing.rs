//! [`Timing`]: when the sound reaches each node, and the delay each wire and output needs.

use crate::wire::{NodeKey, Wire};
use std::collections::BTreeMap;
use tutti_graph_node::{Alignment, Arrival};
use tutti_units::{Latency, Samples};

/// The arrival after a node of arrival `arrival` and latency `latency`.
///
/// The one sum of frames along a path: an arrival is a sum of latencies in `u64`, and a latency is
/// at most `2^32 − 1` frames, so a path of fewer than `2^32` nodes cannot overflow.
pub(crate) const fn arrival_after(arrival: u64, latency: Latency) -> u64 {
    arrival + latency.get().get() as u64
}

/// A place where a graph may need a delay: on a wire, or before an output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Site {
    /// The wire, between its source and its sink.
    Wire(Wire),
    /// The output, after its wires are added up.
    Output(NodeKey),
}

/// When the sound reaches each node and output, and when the outputs line up.
///
/// [`Topology::timing`](crate::Topology::timing) makes one. The *slack* of a [`Site`] is the delay
/// it needs so that every path into a node, and every output, lines up. See that method for an
/// example.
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

    /// Returns the latency the sound has piled up when it reaches `node`, or `None` if there is no
    /// such node or output.
    ///
    /// See [`Topology::timing`](crate::Topology::timing) for an example.
    #[must_use]
    pub fn arrival(&self, node: NodeKey) -> Option<Arrival> {
        self.arrival
            .get(&node)
            .map(|&frames| Arrival::new(Samples::saturating_from(frames)))
    }

    /// Returns the arrival of every node and output, in key order.
    pub fn arrivals(&self) -> impl ExactSizeIterator<Item = (NodeKey, Arrival)> + '_ {
        self.arrival
            .iter()
            .map(|(&node, &frames)| (node, Arrival::new(Samples::saturating_from(frames))))
    }

    /// Returns the largest arrival at any output, which all outputs are brought up to. Zero with no
    /// output.
    #[must_use]
    pub fn alignment(&self) -> Alignment {
        Alignment::new(Samples::saturating_from(self.alignment))
    }

    /// Returns the delay `site` needs, or `None` if it names a node the graph does not have.
    ///
    /// On a wire it is the arrival at the far node, less the arrival and latency of the near one.
    /// Before an output it is the alignment less the output's arrival. See
    /// [`Topology::timing`](crate::Topology::timing) for an example.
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
        Some(Samples::saturating_from(frames))
    }
}
