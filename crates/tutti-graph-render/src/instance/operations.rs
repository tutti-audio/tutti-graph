//! The operations of an instance: each task's operations with every value, line and node state
//! they touch resolved, and the schedule of the tasks.

use super::lines::{LineRef, Lines};
use super::values::Values;
use super::{BuildError, CallSite, expect_verified};
use crate::line::{AudioRing, EventList};
use crate::node::NodeHandle;
use crate::run::{CallState, InPlace, ResolvedCall, ResolvedOperation};
use std::collections::BTreeMap;
use std::sync::Arc;
use tutti_buffers::Float;
use tutti_graph_node::{
    AudioSource, EventPortState, EventSource, PortIndex, RateLimiter, RenderConfig,
};
use tutti_graph_pool::{ExclusiveCell, Schedule};
use tutti_graph_spec::{
    AudioLineSource, AudioSignal, Draft, EventSignal, NodeCall, NodeKey, Operation, Plan, Port,
    Task, ValueId,
};
use tutti_rt_seqlock::Generation;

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
        let Operation::Call(process) = operation else {
            continue;
        };
        if !nodes.contains_key(&process.node) {
            return Err(BuildError::MissingNode(process.node));
        }
        let events = &process.events;
        // The event outputs come first, then the in-place ports: the order of the node's rates.
        let sizes = events
            .outputs
            .iter()
            .chain(events.in_place.iter().map(|tie| &tie.output))
            .map(|&id| expect_verified(draft.program.events.get(id)));
        let limits = plan.event_rates(process.node).map(|(_, limit)| limit);
        let ports = limits
            .zip(sizes)
            .map(|(limit, size)| {
                RateLimiter::with_capacity(limit, size, config.max_block()).map(EventPortState::new)
            })
            .collect::<Result<Box<[EventPortState]>, _>>()?;
        assert_eq!(
            ports.len(),
            events.outputs.len() + events.in_place.len(),
            "a push limit for each event source of a node"
        );
        states.insert(process.node, ports);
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
        // The lines of each node, found once: a process looks up its own and searches no other.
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
                Operation::Call(process) => {
                    let node = &process.node;
                    feeds.add_audio_feeds(process, audio_of.get(node).map_or(&[], Vec::as_slice));
                    feeds.add_event_feeds(process, events_of.get(node).map_or(&[], Vec::as_slice));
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

    /// Feeds each audio line whose source is a port of `process` from the value the port writes.
    pub(super) fn add_audio_feeds(
        &mut self,
        process: &NodeCall,
        lines: &[(Port<AudioSource>, &LineRef<AudioRing<F>>)],
    ) {
        for &(port, line) in lines {
            let value = match port.index {
                AudioSource::Output(output) => {
                    process.audio.outputs.get(output.position()).copied()
                }
                AudioSource::InPlace(port) => process
                    .audio
                    .in_place
                    .get(port.position())
                    .map(|tie| tie.output),
            };
            self.audio.insert(expect_verified(value), line.clone());
        }
    }

    /// Feeds each event line whose source is a port of `process` from the value the port writes. A
    /// node added under the key of a removed one may lack the port: the line is then fed by
    /// nothing, and its draining wires empty it.
    pub(super) fn add_event_feeds(
        &mut self,
        process: &NodeCall,
        lines: &[(Port<EventSource>, &LineRef<EventList>)],
    ) {
        for &(port, line) in lines {
            let value = match port.index {
                EventSource::Output(output) => {
                    process.events.outputs.get(output.position()).copied()
                }
                EventSource::InPlace(port) => process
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
pub(super) struct BuiltOperations<F: Float> {
    pub(super) tasks: Box<[Box<[ResolvedOperation<F>]>]>,
    /// Sorted by key.
    pub(super) calls: Box<[CallSite]>,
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
            let operations = self.task(tasks.len(), task, &mut calls);
            tasks.push(operations);
        }
        calls.sort_unstable();
        BuiltOperations {
            tasks: tasks.into_boxed_slice(),
            calls: calls.into_boxed_slice(),
        }
    }

    /// The operations of `task`, the `position`th, each followed by the feeds of the lines it writes.
    /// A node's call is recorded in `calls`.
    pub(super) fn task(
        &mut self,
        position: usize,
        task: &Task,
        calls: &mut Vec<CallSite>,
    ) -> Box<[ResolvedOperation<F>]> {
        let mut operations = Vec::new();
        for operation in task.operations.iter() {
            if let Operation::Call(process) = operation {
                calls.push(CallSite {
                    key: process.node,
                    task: position,
                    operation: operations.len(),
                });
            }
            operations.push(self.operation(operation));
            self.push_feeds(operation, &mut operations);
        }
        operations.into_boxed_slice()
    }

    pub(super) fn operation(&mut self, operation: &Operation) -> ResolvedOperation<F> {
        let values = self.values;
        match operation {
            Operation::Call(process) => ResolvedOperation::Call(self.call(process)),
            Operation::SumAudio(sum) => ResolvedOperation::SumAudio {
                inputs: sum.inputs.iter().map(|&id| values.audio(id)).collect(),
                output: values.audio(sum.output),
            },
            Operation::SumEvents(sum) => ResolvedOperation::SumEvents {
                inputs: sum.inputs.iter().map(|&id| values.events(id)).collect(),
                output: values.events(sum.output),
            },
            Operation::CopyAudio(copy) => ResolvedOperation::CopyAudio {
                input: values.audio_read(copy.input),
                output: values.audio(copy.output),
            },
            Operation::CopyEvents(copy) => ResolvedOperation::CopyEvents {
                input: values.event_read(copy.input),
                output: values.events(copy.output),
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
                output: values.events(delay.output),
            },
        }
    }

    /// The call of a node over its resolved ports.
    pub(super) fn call(&mut self, process: &NodeCall) -> ResolvedCall<F> {
        let values = self.values;
        let (audio, events) = (&process.audio, &process.events);
        ResolvedCall {
            key: process.node,
            node: Arc::clone(expect_verified(self.nodes.get(&process.node))),
            arrival: expect_verified(self.plan.arrival(process.node)),
            audio_inputs: audio.inputs.iter().map(|&i| values.audio_read(i)).collect(),
            audio_outputs: audio.outputs.iter().map(|&o| values.audio(o)).collect(),
            audio_in_place: audio
                .in_place
                .iter()
                .map(|tie| InPlace {
                    input: values.audio(tie.input),
                    output: values.audio(tie.output),
                })
                .collect(),
            event_inputs: events
                .inputs
                .iter()
                .map(|&i| values.event_read(i))
                .collect(),
            event_outputs: events.outputs.iter().map(|&o| values.events(o)).collect(),
            event_in_place: events
                .in_place
                .iter()
                .map(|tie| InPlace {
                    input: values.events(tie.input),
                    output: values.events(tie.output),
                })
                .collect(),
            state: ExclusiveCell::new(CallState {
                ports: expect_verified(self.port_states.remove(&process.node)),
                refused_reported: 0,
            }),
        }
    }

    /// Pushes the feed of each line fed by a value `operation` writes. A line is fed right after the
    /// operation that writes its value, so every delay that reads the line this block finds what the
    /// operation wrote.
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
                    value: self.values.events(value),
                    list: Arc::clone(&line.shared),
                    length: line.length,
                    plan: self.generation,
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
