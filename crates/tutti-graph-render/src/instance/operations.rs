//! The operations of an instance: each task's operations with every value, line and node state
//! they touch resolved, and the schedule of the tasks.

use super::lines::{LineRef, Lines};
use super::values::Values;
use super::{BuildError, CallSite, expect_verified};
use crate::line::{AudioRing, EventList};
use crate::node::NodeHandle;
use crate::run::{CallState, InPlace, ResolvedCall, ResolvedOperation, ResolvedPorts, tell};
use std::collections::BTreeMap;
use std::sync::Arc;
use tutti_buffers::Float;
use tutti_graph_node::{
    AudioSource, EventPortState, EventSource, PortIndex, Rate, RateLimiter, RenderConfig,
};
use tutti_graph_pool::{ExclusiveCell, Schedule};
use tutti_graph_spec::{
    AudioLineSource, AudioSignal, Draft, EventSignal, NodeCall, NodeKey, Operation, Plan, Port,
    Task, ValueId,
};
use tutti_rt_seqlock::Generation;
use tutti_units::Samples;

/// The state of each event port of every node of the plan, by node: the rate that checks the port's
/// pushes, with a ring as large as the port's value. Every node's state is checked present here,
/// before any memory is taken.
pub(super) fn event_port_states<F: Float>(
    plan: &Plan,
    config: &RenderConfig,
    nodes: &BTreeMap<NodeKey, NodeHandle<F>>,
) -> Result<BTreeMap<NodeKey, Box<[EventPortState]>>, BuildError> {
    let draft = plan.draft();
    let mut states = BTreeMap::new();
    for (_, operation) in draft.tasks.operations() {
        let Operation::Call(call) = operation else {
            continue;
        };
        if !nodes.contains_key(&call.node) {
            return Err(BuildError::MissingNode(call.node));
        }
        let events = &call.events;
        // The event outputs come first, then the in-place ports: the order of the node's rates.
        let sizes = events
            .outputs
            .iter()
            .chain(events.in_place.iter().map(|tie| &tie.output))
            .map(|&id| expect_verified(draft.program.events.get(id)));
        // A plan's rate of a source holds the releases of the node's final call, which `process` is
        // not allowed: the ring has the slots and the limit is the rate without them.
        let releases = plan.final_call(call.node).map_or(Rate::ZERO, Rate::from);
        let limits = plan.event_rates(call.node).map(|(_, rate)| rate);
        let ports = limits
            .zip(sizes)
            .map(|(rate, size)| {
                let limit = Rate::new(rate.get().saturating_sub(releases.get()));
                RateLimiter::with_capacity(limit, size.max(rate), config.max_block())
                    .map(EventPortState::new)
            })
            .collect::<Result<Box<[EventPortState]>, _>>()?;
        assert_eq!(
            ports.len(),
            events.outputs.len() + events.in_place.len(),
            "a push limit for each event source of a node"
        );
        states.insert(call.node, ports);
    }
    Ok(states)
}

/// The line each value is fed into: the value a source's port writes, or the sum of an output's
/// wires.
pub(super) struct Feeds<F: Float> {
    audio: BTreeMap<ValueId<AudioSignal>, LineRef<AudioRing<F>>>,
    events: BTreeMap<ValueId<EventSignal>, LineRef<EventList>>,
}

impl<F: Float> Feeds<F> {
    pub(super) fn new(draft: &Draft, lines: &Lines<F>) -> Self {
        let mut feeds = Self {
            audio: BTreeMap::new(),
            events: BTreeMap::new(),
        };
        // The lines of each node, found once: a node call looks up its own and searches no other.
        let mut audio_of: BTreeMap<NodeKey, Vec<(Port<AudioSource>, &LineRef<AudioRing<F>>)>> =
            BTreeMap::new();
        for (source, line) in &lines.audio {
            if let AudioLineSource::Source(port) = source {
                audio_of.entry(port.node).or_default().push((*port, line));
            }
        }
        let mut events_of: BTreeMap<NodeKey, Vec<(Port<EventSource>, &LineRef<EventList>)>> =
            BTreeMap::new();
        for (port, line) in &lines.events {
            events_of.entry(port.node).or_default().push((*port, line));
        }
        for (_, operation) in draft.tasks.operations() {
            match operation {
                Operation::Call(call) => {
                    let node = &call.node;
                    feeds.add_audio_feeds(call, audio_of.get(node).map_or(&[], Vec::as_slice));
                    feeds.add_event_feeds(call, events_of.get(node).map_or(&[], Vec::as_slice));
                }
                Operation::SumAudio(sum) => {
                    if let Some(line) = lines.audio.get(&AudioLineSource::Output(sum.port.node)) {
                        feeds.audio.insert(sum.output, line.clone());
                    }
                }
                _ => {}
            }
        }
        feeds
    }

    /// Feeds each audio line whose source is a port of `call` from the value the port writes.
    pub(super) fn add_audio_feeds(
        &mut self,
        call: &NodeCall,
        lines: &[(Port<AudioSource>, &LineRef<AudioRing<F>>)],
    ) {
        for &(port, line) in lines {
            let value = match port.index {
                AudioSource::Output(output) => call.audio.outputs.get(output.position()).copied(),
                AudioSource::InPlace(port) => call
                    .audio
                    .in_place
                    .get(port.position())
                    .map(|tie| tie.output),
            };
            self.audio.insert(expect_verified(value), line.clone());
        }
    }

    /// Feeds each event line whose source is a port of `call` from the value the port writes. A
    /// node added under the key of a removed one may lack the port: the line is then fed by
    /// nothing, and its draining wires empty it.
    pub(super) fn add_event_feeds(
        &mut self,
        call: &NodeCall,
        lines: &[(Port<EventSource>, &LineRef<EventList>)],
    ) {
        for &(port, line) in lines {
            let value = match port.index {
                EventSource::Output(output) => call.events.outputs.get(output.position()).copied(),
                EventSource::InPlace(port) => call
                    .events
                    .in_place
                    .get(port.position())
                    .map(|tie| tie.output),
            };
            if let Some(value) = value {
                self.events.insert(value, line.clone());
            }
        }
    }
}

/// The operations of every task and where each node's call is.
pub(crate) struct BuiltOperations<F: Float> {
    /// The operations of each task, by task position: the schedule is built from the same list.
    pub(super) tasks: Box<[Box<[ResolvedOperation<F>]>]>,
    /// Where each node's call is, sorted by key.
    pub(super) calls: Box<[CallSite]>,
    /// The nodes to tell of each plan taken.
    pub(super) told: Box<[NodeKey]>,
}

impl<F: Float> BuiltOperations<F> {
    /// The operations of the task at `position`.
    pub(crate) fn task(&self, position: usize) -> Option<&[ResolvedOperation<F>]> {
        self.tasks.get(position).map(|task| &**task)
    }

    /// Whether these operations call the node of `call`: the same node, or one of the same
    /// continuity under its key.
    pub(crate) fn carries_on(&self, call: &ResolvedCall<F>) -> bool {
        self.call_of(call.key)
            .is_some_and(|next| same_node(next, call))
    }

    /// Whether a node these operations call asks for a final call and `next` no longer has it.
    pub(crate) fn has_final_calls(&self, next: &Self) -> bool {
        self.calls.iter().any(|site| {
            self.call_of(site.key)
                .is_some_and(|call| call.final_call.is_some() && !next.carries_on(call))
        })
    }

    /// The longest fade of a node these operations call and `next` no longer has, if any fades.
    pub(crate) fn longest_fade(&self, next: &Self) -> Option<Samples> {
        self.calls
            .iter()
            .filter_map(|site| {
                let call = self.call_of(site.key)?;
                call.fade_out.filter(|_| !next.carries_on(call))
            })
            .max()
    }

    /// Calls [`adopted`](tutti_graph_node::Processor::adopted) on each node that asked for it.
    pub(crate) fn tell_adopted(&self, generation: Generation) {
        for &key in &*self.told {
            if let Some(call) = self.call_of(key) {
                tell(&mut call.node.lock(), generation);
            }
        }
    }

    /// The call of `node`, if it has one.
    fn call_of(&self, node: NodeKey) -> Option<&ResolvedCall<F>> {
        let at = self
            .calls
            .binary_search_by_key(&node, |site| site.key)
            .ok()?;
        let site = self.calls.get(at)?;
        match self.tasks.get(site.task)?.get(site.operation)? {
            ResolvedOperation::Call(call) => Some(call),
            _ => None,
        }
    }

    /// Copies into each event port's rate window the frames the same port of `old` kept. A node
    /// `old` did not have, by its state and not its key, is left with empty rates.
    ///
    /// Runs on the audio thread at adoption: it allocates nothing, and its work is bounded by the
    /// calls and ports of the two instances.
    pub(super) fn carry_rates_from(&self, old: &Self) {
        for site in &*self.calls {
            let (Some(new), Some(previous)) = (self.call_of(site.key), old.call_of(site.key))
            else {
                continue;
            };
            if !same_node(new, previous) {
                continue;
            }
            let mut state = new.state.lock();
            let before = previous.state.lock();
            for (port, kept) in state.ports.iter_mut().zip(before.ports.iter()) {
                port.limiter_mut().copy_from(kept.limiter());
            }
        }
    }
}

/// Builds the operations of the tasks, with every value, line and node state they touch resolved.
pub(super) struct OperationBuilder<'a, F: Float> {
    pub(super) plan: &'a Plan,
    pub(super) nodes: &'a BTreeMap<NodeKey, NodeHandle<F>>,
    pub(super) values: &'a Values<'a>,
    pub(super) lines: &'a Lines<F>,
    pub(super) feeds: &'a Feeds<F>,
    /// The event port states of the nodes not yet built, which a node's call takes.
    pub(super) port_states: BTreeMap<NodeKey, Box<[EventPortState]>>,
    pub(super) generation: Generation,
}

impl<F: Float> OperationBuilder<'_, F> {
    pub(super) fn build(mut self, draft: &Draft) -> BuiltOperations<F> {
        let mut tasks = Vec::with_capacity(draft.tasks.len());
        let mut calls = Vec::new();
        for task in draft.tasks.task_list() {
            let operations = self.resolve_task(tasks.len(), task, &mut calls);
            tasks.push(operations);
        }
        calls.sort_unstable();
        let told = calls
            .iter()
            .filter(|site| self.plan.has_adoption_call(site.key))
            .map(|site| site.key)
            .collect();
        BuiltOperations {
            told,
            tasks: tasks.into_boxed_slice(),
            calls: calls.into_boxed_slice(),
        }
    }

    /// The operations of `task`, the `position`th, each followed by the feeds of the lines it
    /// writes. A node's call is recorded in `calls`.
    pub(super) fn resolve_task(
        &mut self,
        position: usize,
        task: &Task,
        calls: &mut Vec<CallSite>,
    ) -> Box<[ResolvedOperation<F>]> {
        let mut operations = Vec::new();
        for operation in task.operations.iter() {
            if let Operation::Call(call) = operation {
                calls.push(CallSite {
                    key: call.node,
                    task: position,
                    operation: operations.len(),
                });
            }
            operations.push(self.resolve_operation(operation));
            self.push_feeds(operation, &mut operations);
        }
        operations.into_boxed_slice()
    }

    pub(super) fn resolve_operation(&mut self, operation: &Operation) -> ResolvedOperation<F> {
        let values = self.values;
        match operation {
            Operation::Call(call) => ResolvedOperation::Call(self.resolve_call(call)),
            Operation::SumAudio(sum) => ResolvedOperation::SumAudio {
                inputs: sum.inputs.iter().map(|&id| values.audio(id)).collect(),
                output: values.audio(sum.output),
            },
            Operation::SumEvents(sum) => ResolvedOperation::SumEvents {
                inputs: sum.inputs.iter().map(|&id| values.event(id)).collect(),
                output: values.event(sum.output),
            },
            Operation::CopyAudio(copy) => ResolvedOperation::CopyAudio {
                input: values.audio_read(copy.input),
                output: values.audio(copy.output),
            },
            Operation::CopyEvents(copy) => ResolvedOperation::CopyEvents {
                input: values.event_read(copy.input),
                output: values.event(copy.output),
            },
            Operation::DelayAudio(delay) => ResolvedOperation::DelayAudio {
                ring: Arc::clone(&expect_verified(self.lines.audio.get(&delay.line)).shared),
                length: delay.length.get(),
                output: values.audio(delay.output),
            },
            Operation::DelayEvents(delay) => ResolvedOperation::DelayEvents {
                list: Arc::clone(&expect_verified(self.lines.events.get(&delay.line)).shared),
                length: delay.length.get(),
                generations: delay.generations,
                output: values.event(delay.output),
            },
        }
    }

    /// The call of a node over its resolved ports.
    pub(super) fn resolve_call(&mut self, call: &NodeCall) -> ResolvedCall<F> {
        let values = self.values;
        let (audio, events) = (&call.audio, &call.events);
        let ports = expect_verified(self.port_states.remove(&call.node));
        // Only a debug build checks a report of idle, over ports like the call's own.
        let check_ports = if cfg!(debug_assertions) {
            ports.clone()
        } else {
            Box::default()
        };
        ResolvedCall {
            key: call.node,
            node: Arc::clone(expect_verified(self.nodes.get(&call.node))),
            arrival: expect_verified(self.plan.arrival(call.node)),
            final_call: self.plan.final_call(call.node),
            continuity: self.plan.continuity(call.node),
            fade_out: self.plan.fade_out(call.node),
            audio: ResolvedPorts {
                inputs: audio.inputs.iter().map(|&i| values.audio_read(i)).collect(),
                outputs: audio.outputs.iter().map(|&o| values.audio(o)).collect(),
                in_place: audio
                    .in_place
                    .iter()
                    .map(|tie| InPlace {
                        input: values.audio(tie.input),
                        output: values.audio(tie.output),
                    })
                    .collect(),
            },
            events: ResolvedPorts {
                inputs: events
                    .inputs
                    .iter()
                    .map(|&i| values.event_read(i))
                    .collect(),
                outputs: events.outputs.iter().map(|&o| values.event(o)).collect(),
                in_place: events
                    .in_place
                    .iter()
                    .map(|tie| InPlace {
                        input: values.event(tie.input),
                        output: values.event(tie.output),
                    })
                    .collect(),
            },
            state: ExclusiveCell::new(CallState {
                ports,
                check_ports,
                refused_reported: 0,
            }),
        }
    }

    /// Pushes the feed of each line fed by a value `operation` writes. A line is fed right after
    /// the operation that writes its value, so every delay that reads the line this block finds
    /// what the operation wrote.
    pub(super) fn push_feeds(
        &self,
        operation: &Operation,
        operations: &mut Vec<ResolvedOperation<F>>,
    ) {
        for value in operation.writes::<AudioSignal>() {
            if let Some(line) = self.feeds.audio.get(&value) {
                operations.push(ResolvedOperation::FeedAudio {
                    value: self.values.audio(value),
                    ring: Arc::clone(&line.shared),
                });
            }
        }
        for value in operation.writes::<EventSignal>() {
            if let Some(line) = self.feeds.events.get(&value) {
                operations.push(ResolvedOperation::FeedEvents {
                    value: self.values.event(value),
                    list: Arc::clone(&line.shared),
                    length: line.length,
                    generation: self.generation,
                });
            }
        }
    }
}

/// The schedule of the draft's tasks: each task's priority and the tasks that wait for it.
pub(super) fn schedule(draft: &Draft) -> Schedule {
    let tasks = draft.tasks.tasks().map(|(id, _)| {
        let priority = expect_verified(draft.tasks.priorities().get(id.index())).get();
        let successors = draft
            .tasks
            .successors(id)
            .iter()
            .map(|next| tutti_graph_pool::TaskIndex::new(next.get()));
        tutti_graph_pool::ScheduledTask {
            priority,
            successors,
        }
    });
    expect_verified(Schedule::from_successors(tasks).ok())
}

/// Whether two calls under one key are of one node.
fn same_node<F: Float>(one: &ResolvedCall<F>, other: &ResolvedCall<F>) -> bool {
    Arc::ptr_eq(&one.node, &other.node)
        || one.continuity.is_some() && one.continuity == other.continuity
}
