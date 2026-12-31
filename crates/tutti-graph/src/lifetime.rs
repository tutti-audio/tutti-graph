//! [`WireHistory`]: the event wires of the plan last sent, and the draining wires whose events may still be
//! in the graph.

use std::collections::BTreeMap;
use tutti_graph_node::{EventOutput, EventSink, EventSource, FixedRate, Rate};
use tutti_graph_render::{Release, ReleaseQueue, ReleaseSource};
use tutti_graph_spec::{
    DrainingWire, Lifetimes, NodeKey, Plan, Port, Site, Timing, Topology, Wire,
};
use tutti_rt_seqlock::Generation;
use tutti_units::Samples;

/// The add numbers of the two nodes of a wire. A node removed and added again under its key is
/// another node, of another number.
#[derive(Clone, Copy, Debug)]
struct WireAddNumbers {
    source: u64,
    sink: u64,
}

/// What of a plan says where the sound goes and how late: what the next plan is compared with, to
/// tell whether it interrupts sound that is on its way.
#[derive(Clone, Debug, Default)]
struct SoundPaths {
    /// The add number of each node. A node removed and added again under its key is another.
    node_add_numbers: BTreeMap<NodeKey, u64>,
    /// The delay of each wire.
    wire_delays: BTreeMap<Wire, Samples>,
    /// The delay before each output, after its wires are added up.
    output_delays: BTreeMap<NodeKey, Samples>,
    /// The audio wire into each output that has exactly one. A delay before such an output is in
    /// the delay line of that wire's source, and before any other output in a line of its own.
    sole_output_wires: BTreeMap<NodeKey, Wire>,
}

fn sole_output_wires(topology: &Topology) -> BTreeMap<NodeKey, Wire> {
    // `None` once a second wire is found.
    let mut wires: BTreeMap<NodeKey, Option<Wire>> = BTreeMap::new();
    for wire in topology.wires() {
        if let Wire::Audio { to, .. } = wire
            && topology.is_output(to.node)
        {
            let found = wires.entry(to.node);
            found.and_modify(|sole| *sole = None).or_insert(Some(wire));
        }
    }
    let wires = wires.into_iter();
    wires
        .filter_map(|(output, wire)| Some((output, wire?)))
        .collect()
}

impl SoundPaths {
    fn new(plan: &NextPlan) -> Self {
        let node_add_numbers = plan.topology.node_keys();
        let node_add_numbers = node_add_numbers
            .filter_map(|node| Some((node, (plan.add_number_of)(node)?)))
            .collect();
        let wire_delays = plan.topology.wires();
        let output_delays = plan.topology.outputs();
        Self {
            node_add_numbers,
            wire_delays: wire_delays.map(|wire| (wire, plan.length(wire))).collect(),
            output_delays: output_delays
                .map(|(output, _)| (output, plan.output_delay(output)))
                .collect(),
            sole_output_wires: sole_output_wires(plan.topology),
        }
    }

    /// Whether sound that is on its way in the plan of these paths can come out at another time in
    /// `plan`, whose paths are `next`, or not at all, as
    /// [`Commit::interrupts_sound`](tutti_graph_node::Commit::interrupts_sound) says.
    fn is_interrupted_by(&self, plan: &NextPlan, next: &Self) -> bool {
        let is_node_dropped = |(&node, &add_number)| (plan.add_number_of)(node) != Some(add_number);
        // A gone event wire too: what is in a delay line before it never comes through.
        let is_wire_interrupted = |(&wire, &delay): (&Wire, &Samples)| {
            !plan.topology.contains_wire(wire) || plan.length(wire) != delay
        };
        // A shorter delay too: its reader jumps over what is in the line.
        let is_output_moved =
            |(&output, &delay): (&NodeKey, &Samples)| plan.output_delay(output) != delay;
        // The delay is then read from a line of the output's own, which holds nothing yet.
        let is_line_left = |(output, wire): (&NodeKey, &Wire)| {
            let is_delayed = self.output_delays.get(output) > Some(&Samples::ZERO);
            is_delayed && next.sole_output_wires.get(output) != Some(wire)
        };
        self.node_add_numbers.iter().any(is_node_dropped)
            || self.wire_delays.iter().any(is_wire_interrupted)
            || self.output_delays.iter().any(is_output_moved)
            || self.sole_output_wires.iter().any(is_line_left)
    }
}

/// A connected event wire of the plan last sent.
#[derive(Clone, Copy, Debug)]
struct ConnectedWire {
    from: Port<EventSource>,
    to: Port<EventSink>,
    add_numbers: WireAddNumbers,
    length: Samples,
    /// The rate of its source in that plan: the most events its sink got over it in a window.
    rate: Rate,
    since: Generation,
    /// What its source may release, if its node asked for a final call. It is the node of that
    /// plan that sent what may still sound, so it releases even if another carries it on without
    /// asking for one.
    source_release_rate: Option<FixedRate>,
}

/// What a new plan does with a connected wire of the plan last sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WireFate {
    /// The new plan has the wire as it was (same ends, same nodes, same length): it stays
    /// connected.
    Keep,
    /// The wire is gone or changed, and its sink node is still the same: its events may still be in
    /// the graph.
    Drain,
    /// The wire's sink node was removed or added again: nothing reads the wire.
    Drop,
}

impl ConnectedWire {
    /// What the plan `plan` does with this wire.
    fn fate(&self, plan: &NextPlan) -> WireFate {
        let now = Wire::Event {
            from: self.from,
            to: self.to,
        };
        let sink_unchanged = (plan.add_number_of)(self.to.node) == Some(self.add_numbers.sink);
        let nodes_unchanged =
            sink_unchanged && (plan.add_number_of)(self.from.node) == Some(self.add_numbers.source);
        if plan.topology.contains_wire(now) && nodes_unchanged && plan.length(now) == self.length {
            WireFate::Keep
        } else if sink_unchanged {
            WireFate::Drain
        } else {
            WireFate::Drop
        }
    }
}

/// A draining wire, with the frame from which none of its events can be in the graph.
#[derive(Clone, Debug)]
struct DrainingWireEntry {
    wire: DrainingWire,
    /// The add of its sink's node: once that node goes, so does the wire.
    sink: u64,
    /// The first plan without the wire, until the graph sees it adopted.
    replaced_by: Generation,
    /// The frames rendered when the graph first saw that plan adopted: no earlier than the
    /// adoption.
    adopted_at: Option<u64>,
    /// The longest path after its sink, of event-wire lengths and node latencies, in any plan since
    /// the last one that had the wire.
    downstream_frames: usize,
    /// The frame from which no event of the wire, or made from one, is in a line or a window: 0
    /// until `adopted_at` is known.
    last_frame: u64,
    /// The queue of the releases of a wire the node `from` kept, and their number.
    release: Option<(ReleaseQueue, FixedRate)>,
}

/// The event wires of the plan last sent, and the draining wires.
///
/// A wire drains when a plan no longer has it as it was: disconnected, its length changed, or one
/// of its nodes removed or added again. It delivers the events sent over it until then, and its
/// rate counts at its sink, until its `last_frame`: the frame the plan without it was adopted at
/// (`adopted_at`), plus its sink's latency, its length, the longest path after the sink of line
/// lengths and latencies in the last plan that had it and every plan since (`downstream_frames`),
/// and the largest block. A wire whose sink is removed leaves at once: nothing reads it.
#[derive(Clone, Debug, Default)]
pub(crate) struct WireHistory {
    connected: Vec<ConnectedWire>,
    draining: Vec<DrainingWireEntry>,
    /// The longest path after each node in the plan last sent.
    downstream_frames: BTreeMap<NodeKey, usize>,
    /// Where the sound goes in the plan last sent.
    sound_paths: Box<SoundPaths>,
}

/// The wires of the plan to send, made by [`WireHistory::prepare`]: kept apart until the plan is
/// sent.
pub(crate) struct PendingWires {
    lifetimes: Lifetimes,
    /// The wires as they are once the plan is sent, with no rate until it is read.
    next: WireHistory,
    /// The removed wires whose sources release, in the last block of the plan being replaced.
    released_wires: Vec<ReleasedWire>,
    /// Whether the plan interrupts sound of the plan last sent.
    interrupts_sound: bool,
}

/// An event wire the next plan removes while its source, which asked for a final call, stays.
struct ReleasedWire {
    from: Port<EventOutput>,
    to: Port<EventSink>,
    delay: Samples,
    releases: FixedRate,
    queue: ReleaseQueue,
    /// The rate of the source's port in the plan being replaced.
    rate: Rate,
}

impl PendingWires {
    /// The wires as they are once the plan is sent.
    pub(crate) fn into_history(self) -> WireHistory {
        self.next
    }

    /// Whether the plan to send interrupts sound that is on its way in the plan it follows.
    pub(crate) const fn interrupts_sound(&self) -> bool {
        self.interrupts_sound
    }

    /// What the plan is compiled with.
    pub(crate) const fn lifetimes(&self) -> &Lifetimes {
        &self.lifetimes
    }

    /// Reads each connected wire's rate from `plan`, the plan compiled with these wires.
    pub(crate) fn read_rates(&mut self, plan: &Plan) {
        for wire in &mut self.next.connected {
            wire.rate = plan.event_rate(wire.from).unwrap_or(Rate::ZERO);
        }
    }

    /// The removed wires the next instance delivers releases of: those removed now, and those whose
    /// queue still drains. Read after [`read_rates`](Self::read_rates).
    pub(crate) fn releases(&self) -> Vec<Release> {
        // The most events a sink's port holds in a block without releases, over the plan being
        // replaced and the next: the rates of every wire into it.
        let room = |sink: Port<EventSink>, releases: FixedRate| {
            let connected = self.next.connected.iter().filter(|wire| wire.to == sink);
            let draining = self.next.draining.iter().map(|entry| &entry.wire);
            let draining = draining.filter(|wire| wire.sink() == sink);
            let released_wires = self.released_wires.iter().filter(|wire| wire.to == sink);
            connected
                .map(|wire| wire.rate)
                .chain(draining.map(DrainingWire::rate))
                .chain(released_wires.map(|wire| wire.rate))
                .fold(Rate::from(releases), Rate::saturating_add)
        };
        let now = self.released_wires.iter().map(|wire| Release {
            sink: wire.to,
            delay: wire.delay,
            source: Some(ReleaseSource {
                port: wire.from,
                releases: wire.releases,
            }),
            queue: wire.queue.clone(),
            room: room(wire.to, wire.releases),
        });
        let earlier = self.next.draining.iter().filter_map(|entry| {
            let (queue, releases) = entry.release.as_ref()?;
            let sink = entry.wire.sink();
            // A wire removed now is already listed, with its source.
            let listed = self
                .released_wires
                .iter()
                .any(|wire| wire.queue.is_same(queue));
            (!listed).then(|| Release {
                sink,
                delay: entry.wire.length(),
                source: None,
                queue: queue.clone(),
                room: room(sink, *releases),
            })
        });
        now.chain(earlier).collect()
    }
}

impl WireHistory {
    /// Fixes the adoption frame of each draining wire whose replacing plan `adopted` has reached,
    /// `frames` being the frames rendered when the adoption was seen.
    pub(crate) fn record_adoption(&mut self, adopted: Generation, frames: u64) {
        for draining in &mut self.draining {
            if draining.adopted_at.is_none() && adopted.has_reached(draining.replaced_by) {
                draining.adopted_at = Some(frames);
            }
        }
    }

    /// The wires of the plan of `generation` over `topology`, whose nodes have the add numbers
    /// `add_number_of` gives, at `frames` rendered, for blocks of at most `largest` frames. The
    /// plan last sent is `last`.
    ///
    /// Three steps, each over the state of the plan last sent: the draining wires that still
    /// deliver stay draining ([`Self::still_draining`]); the connected wires that stay as they were
    /// keep their `since`, and the rest start draining ([`Self::drain_changed_wires`]); the wires
    /// of the new plan are connected ([`connect_wires`]).
    pub(crate) fn prepare(
        &self,
        topology: &Topology,
        add_number_of: &dyn Fn(NodeKey) -> Option<u64>,
        last: Generation,
        generation: Generation,
        frames: u64,
        max_block: Samples,
    ) -> PendingWires {
        let timing = topology.timing();
        let plan = NextPlan {
            topology,
            add_number_of,
            downstream_frames: downstream_frames_by_node(topology, &timing),
            timing,
        };
        let mut draining = self.still_draining(&plan, frames, max_block);
        let released_wires = self.released_wires(&plan);
        let kept =
            self.drain_changed_wires(&plan, last, generation, &released_wires, &mut draining);
        let (lifetimes, connected) = connect_wires(&plan, &kept, generation, &draining);
        let sound_paths = Box::new(SoundPaths::new(&plan));
        PendingWires {
            released_wires,
            lifetimes,
            interrupts_sound: self.sound_paths.is_interrupted_by(&plan, &sound_paths),
            next: WireHistory {
                connected,
                draining,
                sound_paths,
                downstream_frames: plan.downstream_frames,
            },
        }
    }

    /// The draining wires that can still have an event in the graph at `frames`, each with its
    /// `downstream_frames` and `last_frame` brought up to date.
    ///
    /// A wire whose sink node is gone or was added again is dropped: nothing reads it. A wire that
    /// has not been adopted yet stays; one that has stays until `last_frame`, which only ever
    /// grows. The wires `plan` removes from an event output whose node it keeps and which asked for
    /// a final call.
    fn released_wires(&self, plan: &NextPlan) -> Vec<ReleasedWire> {
        let removed = self.connected.iter().filter_map(|wire| {
            let EventSource::Output(port) = wire.from.index else {
                return None;
            };
            let source_stays =
                (plan.add_number_of)(wire.from.node) == Some(wire.add_numbers.source);
            let wired = plan.topology.contains_wire(Wire::Event {
                from: wire.from,
                to: wire.to,
            }) && (plan.add_number_of)(wire.to.node) == Some(wire.add_numbers.sink);
            if !source_stays || wired {
                return None;
            }
            let releases = wire.source_release_rate?;
            (releases != FixedRate::ZERO).then(|| ReleasedWire {
                from: Port {
                    node: wire.from.node,
                    index: port,
                },
                to: wire.to,
                delay: wire.length,
                releases,
                queue: ReleaseQueue::new(releases),
                rate: wire.rate,
            })
        });
        removed.collect()
    }

    fn still_draining(
        &self,
        plan: &NextPlan,
        frames: u64,
        max_block: Samples,
    ) -> Vec<DrainingWireEntry> {
        let mut draining = Vec::new();
        for old in &self.draining {
            let mut old = old.clone();
            let node = old.wire.sink().node;
            if (plan.add_number_of)(node) != Some(old.sink) {
                continue;
            }
            old.downstream_frames = old.downstream_frames.max(plan.downstream_frames_of(node));
            if let Some(adopted_at) = old.adopted_at {
                let last_frame = last_frame(
                    adopted_at,
                    plan.latency(node),
                    old.wire.length().get(),
                    old.downstream_frames,
                    max_block.get(),
                );
                old.last_frame = old.last_frame.max(last_frame);
                if frames >= old.last_frame {
                    continue;
                }
            }
            draining.push(old);
        }
        draining
    }

    /// Sorts the connected wires of the plan last sent: a wire the new plan has as it was (same
    /// ends, same nodes, same length) is returned with its `since`; any other whose sink node is
    /// still the same is pushed onto `draining`, replaced by `generation`. A wire whose sink node
    /// changed is dropped.
    fn drain_changed_wires(
        &self,
        plan: &NextPlan,
        last: Generation,
        generation: Generation,
        released_wires: &[ReleasedWire],
        draining: &mut Vec<DrainingWireEntry>,
    ) -> BTreeMap<(Port<EventSource>, Port<EventSink>), Generation> {
        let mut kept = BTreeMap::new();
        for wire in &self.connected {
            match wire.fate(plan) {
                WireFate::Keep => {
                    kept.insert((wire.from, wire.to), wire.since);
                }
                WireFate::Drain => {
                    let mut entry = self.start_draining(wire, plan, last, generation);
                    entry.release = released_wires
                        .iter()
                        .find(|released_wire| {
                            released_wire.from.node == wire.from.node
                                && wire.from.index == EventSource::Output(released_wire.from.index)
                                && released_wire.to == wire.to
                        })
                        .map(|released_wire| (released_wire.queue.clone(), released_wire.releases));
                    draining.push(entry);
                }
                WireFate::Drop => {}
            }
        }
        kept
    }

    /// `wire` as a draining wire of the plan last sent, `last`, replaced by `generation`. Its
    /// `downstream_frames` is the longer of its path in the plan last sent and in the new one.
    fn start_draining(
        &self,
        wire: &ConnectedWire,
        plan: &NextPlan,
        last: Generation,
        generation: Generation,
    ) -> DrainingWireEntry {
        let node = wire.to.node;
        let before = self.downstream_frames.get(&node).copied().unwrap_or(0);
        DrainingWireEntry {
            wire: DrainingWire::new(
                wire.from,
                wire.to,
                wire.length,
                wire.rate,
                Some(wire.since),
                last,
            ),
            sink: wire.add_numbers.sink,
            replaced_by: generation,
            adopted_at: None,
            downstream_frames: before.max(plan.downstream_frames_of(node)),
            last_frame: 0,
            release: None,
        }
    }
}

/// The frame from which no event of a draining wire is in the graph: the wire was replaced by a
/// plan adopted at frame `adopted_at`, and its last event leaves its line `wire_length` frames
/// after, crosses its sink (`sink_latency` frames), the nodes after it (`downstream_frames`) and a
/// block of at most `largest_block` frames. Every term saturates.
fn last_frame(
    adopted_at: u64,
    sink_latency: usize,
    wire_length: usize,
    downstream_frames: usize,
    largest_block: usize,
) -> u64 {
    adopted_at
        .saturating_add(saturating_u64(sink_latency))
        .saturating_add(saturating_u64(wire_length))
        .saturating_add(saturating_u64(downstream_frames))
        .saturating_add(saturating_u64(largest_block))
}

/// The plan being made by [`WireHistory::prepare`]: its topology, the add numbers of its nodes and
/// the longest path after each node.
struct NextPlan<'a> {
    topology: &'a Topology,
    /// The number of each node's add.
    add_number_of: &'a dyn Fn(NodeKey) -> Option<u64>,
    /// The timing of `topology`, made once for the commit.
    timing: Timing,
    downstream_frames: BTreeMap<NodeKey, usize>,
}

impl NextPlan<'_> {
    /// The length of `wire`: its slack, in frames.
    fn length(&self, wire: Wire) -> Samples {
        slack(&self.timing, wire)
    }

    /// The delay before `output`, in frames; 0 for an output the graph does not have.
    fn output_delay(&self, output: NodeKey) -> Samples {
        let delay = self.timing.slack(Site::Output(output));
        delay.unwrap_or(Samples::ZERO)
    }

    /// The latency of `node`, in frames; 0 for a node the graph does not have.
    fn latency(&self, node: NodeKey) -> usize {
        latency(self.topology, node)
    }

    /// The longest path after `node`; 0 for a node with no event wire out.
    fn downstream_frames_of(&self, node: NodeKey) -> usize {
        self.downstream_frames.get(&node).copied().unwrap_or(0)
    }
}

/// The event wires of `plan` as connected wires, with the `since` of each: the one in `kept` when
/// the wire is there, else `generation`. The lifetimes state those `since`, and each of `draining`.
fn connect_wires(
    plan: &NextPlan,
    kept: &BTreeMap<(Port<EventSource>, Port<EventSink>), Generation>,
    generation: Generation,
    draining: &[DrainingWireEntry],
) -> (Lifetimes, Vec<ConnectedWire>) {
    let add = |node: NodeKey| (plan.add_number_of)(node).unwrap_or(0);
    let mut lifetimes = Lifetimes::new();
    let mut connected = Vec::new();
    for wire in plan.topology.wires() {
        let Wire::Event { from, to } = wire else {
            continue;
        };
        let since = kept.get(&(from, to)).copied().unwrap_or(generation);
        lifetimes.record_connection(from, to, since);
        connected.push(ConnectedWire {
            from,
            to,
            add_numbers: WireAddNumbers {
                source: add(from.node),
                sink: add(to.node),
            },
            length: plan.length(wire),
            rate: Rate::ZERO,
            since,
            source_release_rate: plan
                .topology
                .declaration(from.node)
                .and_then(|declaration| declaration.final_call()),
        });
    }
    for draining in draining {
        lifetimes.add_draining(draining.wire);
    }
    (lifetimes, connected)
}

/// The slack of `wire` in `timing`; zero for a wire it does not time.
fn slack(timing: &Timing, wire: Wire) -> Samples {
    timing.slack(Site::Wire(wire)).unwrap_or(Samples::ZERO)
}

/// The latency of `node` in `topology`, in frames; 0 for a node it does not have.
fn latency(topology: &Topology, node: NodeKey) -> usize {
    topology
        .declaration(node)
        .map_or(0, |declaration| declaration.latency().get().get())
}

/// An event wire with the node at its sink.
struct EventWire {
    wire: Wire,
    to: NodeKey,
}

/// For each node of `topology`, the longest path after it of event wires and nodes: each wire's
/// length and the latency of the node it ends at. `timing` is the topology's.
fn downstream_frames_by_node(topology: &Topology, timing: &Timing) -> BTreeMap<NodeKey, usize> {
    let mut out_of: BTreeMap<NodeKey, Vec<EventWire>> = BTreeMap::new();
    for wire in topology.wires() {
        if let Wire::Event { from, to } = wire {
            out_of
                .entry(from.node)
                .or_default()
                .push(EventWire { wire, to: to.node });
        }
    }
    let mut downstream_frames: BTreeMap<NodeKey, usize> = BTreeMap::new();
    for &node in topology.topological_order().iter().rev() {
        let longest = out_of
            .get(&node)
            .into_iter()
            .flatten()
            .map(|out| {
                slack(timing, out.wire)
                    .get()
                    .saturating_add(latency(topology, out.to))
                    .saturating_add(downstream_frames.get(&out.to).copied().unwrap_or(0))
            })
            .max()
            .unwrap_or(0);
        downstream_frames.insert(node, longest);
    }
    downstream_frames
}

/// A frame count as a `u64`; one past `u64::MAX` frames is never rendered.
fn saturating_u64(frames: usize) -> u64 {
    u64::try_from(frames).unwrap_or(u64::MAX)
}
