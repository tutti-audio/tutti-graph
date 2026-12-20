//! The first check: the draft is well formed and agrees with the declarations and the rates.

use super::derive::GraphFacts;
use super::{
    AnyValueId, Dataflow, DelayKey, DelayRecord, Delays, PerSignal, ValueAccess, VerifyError,
};
use crate::plan::Draft;
use crate::program::{InPlace, Input, NodeCall, Operation, PortValues, ValueId};
use crate::signal::{AudioSignal, EventSignal, Signal};
use crate::taskgraph::OperationId;
use crate::topology::Topology;
use crate::wire::{NodeKey, Port};
use core::marker::PhantomData;
use std::collections::BTreeMap;
use tutti_buffers::ChannelCount;
use tutti_graph_node::{Declaration, EventSource, PortKind};

pub(super) fn check(
    topology: &Topology,
    draft: &Draft,
    derived: &GraphFacts,
) -> Result<Dataflow, VerifyError> {
    check_tasks(topology, draft)?;
    check_output_keys(topology, draft)?;
    check_arena::<AudioSignal>(draft)?;
    check_arena::<EventSignal>(draft)?;
    let process_of = check_processes(topology, draft)?;
    let audio = accesses::<AudioSignal>(draft)?;
    let events = accesses::<EventSignal>(draft)?;
    check_process_ports(topology, draft, derived)?;
    let audio_sums = check_sums::<AudioSignal>(draft)?;
    let event_sums = check_sums::<EventSignal>(draft)?;
    let audio_delays = check_delay_form::<AudioSignal>(draft, derived)?;
    let event_delays = check_delay_form::<EventSignal>(draft, derived)?;
    let audio_copies = check_copies::<AudioSignal>(draft)?;
    let event_copies = check_copies::<EventSignal>(draft)?;
    let output_values = check_outputs(topology, draft)?;
    Ok(Dataflow {
        audio,
        events,
        process_of,
        audio_delays,
        event_delays,
        audio_sums,
        event_sums,
        audio_copies,
        event_copies,
        output_values,
    })
}

/// The ports of every `NodeCall` have the counts and sizes its node's declaration needs.
fn check_process_ports(
    topology: &Topology,
    draft: &Draft,
    derived: &GraphFacts,
) -> Result<(), VerifyError> {
    for (at, operation) in draft.tasks.operations() {
        if let Operation::Call(process) = operation {
            let declaration = topology
                .declaration(process.node)
                .expect("a node, checked above");
            check_audio_ports(draft, at, process, declaration)?;
            check_event_ports(draft, at, process, declaration, derived)?;
        }
    }
    Ok(())
}

/// Every task has an operation and a source of its own in the graph.
fn check_tasks(topology: &Topology, draft: &Draft) -> Result<(), VerifyError> {
    let mut task_of = BTreeMap::new();
    for (task, items) in draft.tasks.tasks() {
        if items.operations.is_empty() {
            return Err(VerifyError::EmptyTask { task });
        }
        if topology.declaration(items.head).is_none() {
            return Err(VerifyError::UnknownTaskHead {
                task,
                node: items.head,
            });
        }
        if let Some(first) = task_of.insert(items.head, task) {
            return Err(VerifyError::DuplicateTaskHead {
                node: items.head,
                first,
                second: task,
            });
        }
    }
    Ok(())
}

/// The program has one entry per output of the graph, in key order.
fn check_output_keys(topology: &Topology, draft: &Draft) -> Result<(), VerifyError> {
    let program = draft.program.outputs.iter().map(|output| output.node);
    if program.eq(topology.outputs().map(|(node, _)| node)) {
        Ok(())
    } else {
        Err(VerifyError::OutputKeyMismatch)
    }
}

/// The arena places every value, and inside its length.
fn check_arena<K: PerSignal>(draft: &Draft) -> Result<(), VerifyError> {
    let sizes = K::sizes(draft);
    let arena = K::arena(draft);
    if arena.offsets.len() != sizes.len() {
        return Err(VerifyError::ValueOffsetCount {
            signal: K::SIGNAL,
            offsets: arena.offsets.len(),
            values: sizes.len(),
        });
    }
    for (value, (&offset, size)) in arena.offsets.iter().zip(sizes.iter()).enumerate() {
        let length = K::units(size);
        let inside = u64::from(offset)
            .checked_add(length)
            .is_some_and(|end| end <= u64::from(arena.len));
        if !inside {
            return Err(VerifyError::ValueOutsideArena {
                value: AnyValueId::from(ValueId::<K>::from_position(value)),
                offset,
                length,
                arena_len: arena.len,
            });
        }
    }
    Ok(())
}

/// Every node of the graph has one `NodeCall`, and no `NodeCall` calls anything else.
fn check_processes(
    topology: &Topology,
    draft: &Draft,
) -> Result<BTreeMap<NodeKey, OperationId>, VerifyError> {
    let mut process_of = BTreeMap::new();
    for (at, operation) in draft.tasks.operations() {
        let Operation::Call(process) = operation else {
            continue;
        };
        if topology.declaration(process.node).is_none() || topology.is_output(process.node) {
            return Err(VerifyError::UnknownNode {
                at,
                node: process.node,
            });
        }
        if let Some(first) = process_of.insert(process.node, at) {
            return Err(VerifyError::DuplicateNodeCall {
                node: process.node,
                first,
                second: at,
            });
        }
    }
    if let Some((node, _)) = topology
        .nodes()
        .find(|(node, _)| !process_of.contains_key(node))
    {
        return Err(VerifyError::MissingNodeCall { node });
    }
    Ok(process_of)
}

/// The writer and readers of every value: every id is in range and every value has one writer.
fn accesses<K: PerSignal>(draft: &Draft) -> Result<ValueAccess<K>, VerifyError> {
    let count = K::sizes(draft).len();
    let mut writer: Vec<Option<OperationId>> = vec![None; count];
    let mut readers: Vec<Vec<OperationId>> = vec![Vec::new(); count];
    let unknown = |at, value: ValueId<K>| VerifyError::UnknownValue {
        at,
        value: AnyValueId::from(value),
    };
    for (at, operation) in draft.tasks.operations() {
        for value in operation.reads::<K>() {
            readers
                .get_mut(value.get() as usize)
                .ok_or_else(|| unknown(at, value))?
                .push(at);
        }
        for value in operation.writes::<K>() {
            let slot = writer
                .get_mut(value.get() as usize)
                .ok_or_else(|| unknown(at, value))?;
            if let Some(first) = slot.replace(at) {
                return Err(VerifyError::DuplicateWriter {
                    value: AnyValueId::from(value),
                    first,
                    second: at,
                });
            }
        }
    }
    let writer = writer
        .into_iter()
        .enumerate()
        .map(|(value, at)| {
            at.ok_or(VerifyError::MissingWriter {
                value: AnyValueId::from(ValueId::<K>::from_position(value)),
            })
        })
        .collect::<Result<_, _>>()?;
    Ok(ValueAccess {
        writer,
        readers,
        signal: PhantomData,
    })
}

/// The size each port of one kind of a process needs, and the kind's name in errors.
struct Expected {
    kind: PortKind,
    sizes: Vec<u64>,
}

/// What a process's ports of one signal need: inputs (`None` where an input's size is its writer's),
/// outputs and in-place ports.
struct Needs {
    inputs: Expected,
    check_inputs: bool,
    outputs: Expected,
    in_place: Expected,
}

fn check_audio_ports(
    draft: &Draft,
    at: OperationId,
    process: &NodeCall,
    declaration: &Declaration,
) -> Result<(), VerifyError> {
    let channels = |map: &tutti_buffers::ChannelMap| map.channels().count() as u64;
    let needs = Needs {
        inputs: Expected {
            kind: PortKind::AudioInput,
            sizes: declaration
                .audio_inputs()
                .iter()
                .map(|(_, map)| channels(map))
                .collect(),
        },
        check_inputs: true,
        outputs: Expected {
            kind: PortKind::AudioOutput,
            sizes: declaration
                .audio_outputs()
                .iter()
                .map(|(_, map)| channels(map))
                .collect(),
        },
        in_place: Expected {
            kind: PortKind::AudioInPlace,
            sizes: declaration
                .audio_in_places()
                .iter()
                .map(|(_, map)| channels(map))
                .collect(),
        },
    };
    check_ports(draft, at, process.node, &process.audio, &needs)
}

fn check_event_ports(
    draft: &Draft,
    at: OperationId,
    process: &NodeCall,
    declaration: &Declaration,
    derived: &GraphFacts,
) -> Result<(), VerifyError> {
    let rate = |source: EventSource| derived.source_rate(Port::new(process.node, source)).get();
    let needs = Needs {
        inputs: Expected {
            kind: PortKind::EventInput,
            sizes: vec![0; declaration.event_inputs().len()],
        },
        check_inputs: false,
        outputs: Expected {
            kind: PortKind::EventOutput,
            sizes: declaration
                .event_outputs()
                .iter()
                .map(|(port, _)| rate(EventSource::Output(port)))
                .collect(),
        },
        in_place: Expected {
            kind: PortKind::EventInPlace,
            sizes: declaration
                .event_in_places()
                .iter()
                .map(|(port, _)| rate(EventSource::InPlace(port)))
                .collect(),
        },
    };
    check_ports(draft, at, process.node, &process.events, &needs)
}

/// The ports of one signal of a process have the counts and sizes the declaration needs. The input
/// of an in-place port is no larger than its output, and as large for audio.
fn check_ports<K: PerSignal>(
    draft: &Draft,
    at: OperationId,
    node: NodeKey,
    ports: &PortValues<K>,
    needs: &Needs,
) -> Result<(), VerifyError> {
    let count = |expected: &Expected, found: usize| {
        if expected.sizes.len() == found {
            Ok(())
        } else {
            Err(VerifyError::NodeCallPortCount {
                at,
                node,
                port_kind: expected.kind,
                expected: expected.sizes.len(),
                found,
            })
        }
    };
    let size = |kind, position, expected: u64, found: u64| {
        if expected == found {
            Ok(())
        } else {
            Err(VerifyError::ProcessPortSize {
                at,
                node,
                port_kind: kind,
                position,
                expected,
                found,
            })
        }
    };
    count(&needs.inputs, ports.inputs.len())?;
    count(&needs.outputs, ports.outputs.len())?;
    count(&needs.in_place, ports.in_place.len())?;
    if needs.check_inputs {
        for (position, (&expected, &input)) in
            needs.inputs.sizes.iter().zip(&ports.inputs).enumerate()
        {
            size(
                needs.inputs.kind,
                position,
                expected,
                K::input_size(draft, input),
            )?;
        }
    }
    for (position, (&expected, &value)) in
        needs.outputs.sizes.iter().zip(&ports.outputs).enumerate()
    {
        size(
            needs.outputs.kind,
            position,
            expected,
            K::size(draft, value),
        )?;
    }
    for (position, (&expected, port)) in
        needs.in_place.sizes.iter().zip(&ports.in_place).enumerate()
    {
        let output = K::size(draft, port.output);
        size(needs.in_place.kind, position, expected, output)?;
        check_in_place_fit::<K>(
            draft,
            at,
            node,
            InPlacePort {
                kind: needs.in_place.kind,
                position,
            },
            port,
        )?;
    }
    Ok(())
}

/// Which in-place port of a process: its kind and its position among the ports of that kind.
struct InPlacePort {
    kind: PortKind,
    position: usize,
}

/// The input of the in-place `port` is no larger than its output, and as large for audio.
fn check_in_place_fit<K: PerSignal>(
    draft: &Draft,
    at: OperationId,
    node: NodeKey,
    which: InPlacePort,
    port: &InPlace<K>,
) -> Result<(), VerifyError> {
    let input = K::size(draft, port.input);
    let output = K::size(draft, port.output);
    let fits = match K::SIGNAL {
        Signal::Audio => input == output,
        Signal::Event => input <= output,
    };
    if fits {
        Ok(())
    } else {
        Err(VerifyError::InPlaceSize {
            at,
            node,
            port_kind: which.kind,
            position: which.position,
            input,
            output,
        })
    }
}

fn operation_size<K: PerSignal>(
    at: OperationId,
    expected: u64,
    found: u64,
) -> Result<(), VerifyError> {
    if expected == found {
        Ok(())
    } else {
        Err(VerifyError::OperationSize {
            at,
            signal: K::SIGNAL,
            expected,
            found,
        })
    }
}

/// Every sum writes the size of what it adds, and no two sums fill one sink.
///
/// An audio sum adds values of its own width; an event sum holds as many slots as its inputs together.
fn check_sums<K: PerSignal>(draft: &Draft) -> Result<BTreeMap<K::Sink, OperationId>, VerifyError> {
    let mut sums = BTreeMap::new();
    for (at, operation) in draft.tasks.operations() {
        let Some(sum) = operation.as_sum::<K>() else {
            continue;
        };
        let found = K::size(draft, sum.output);
        match K::SIGNAL {
            Signal::Audio => {
                for &input in &sum.inputs {
                    operation_size::<K>(at, found, K::size(draft, input))?;
                }
            }
            Signal::Event => {
                let total = sum.inputs.iter().fold(0u64, |total, &input| {
                    total.saturating_add(K::size(draft, input))
                });
                operation_size::<K>(at, total, found)?;
            }
        }
        if let Some(first) = sums.insert(sum.port, at) {
            return Err(VerifyError::DuplicateSum {
                signal: K::SIGNAL,
                first,
                second: at,
            });
        }
    }
    Ok(sums)
}

/// Every delay reads a line the graph needs, within its length, writes the size of what it delivers,
/// and no two read one line the same length back for the same plans.
fn check_delay_form<K: PerSignal>(
    draft: &Draft,
    derived: &GraphFacts,
) -> Result<Delays<K>, VerifyError> {
    let mut delays: Delays<K> = BTreeMap::new();
    for (at, operation) in draft.tasks.operations() {
        let Some(delay) = operation.as_delay::<K>() else {
            continue;
        };
        let line = K::lines(derived)
            .get(delay.line)
            .ok_or(VerifyError::UnknownLine {
                at,
                line: K::any_line_source(delay.line),
            })?;
        if delay.length > line.length {
            return Err(VerifyError::DelayPastLine {
                at,
                line: K::any_line_source(delay.line),
                length: delay.length,
                line_length: line.length,
            });
        }
        let key = DelayKey {
            line: delay.line,
            length: delay.length.get(),
            generations: delay.generations,
        };
        operation_size::<K>(
            at,
            K::delay_size(derived, key),
            K::size(draft, delay.output),
        )?;
        let record = DelayRecord {
            at,
            output: delay.output,
        };
        if let Some(first) = delays.insert(key, record) {
            return Err(VerifyError::DuplicateDelay {
                line: K::any_line_source(delay.line),
                length: delay.length,
                first: first.at,
                second: at,
            });
        }
    }
    Ok(delays)
}

/// Every copy writes the size of what it copies.
fn check_copies<K: PerSignal>(
    draft: &Draft,
) -> Result<BTreeMap<ValueId<K>, OperationId>, VerifyError> {
    let mut copies = BTreeMap::new();
    for (at, operation) in draft.tasks.operations() {
        let Some(copy) = operation.as_copy::<K>() else {
            continue;
        };
        operation_size::<K>(
            at,
            K::input_size(draft, copy.input),
            K::size(draft, copy.output),
        )?;
        copies.insert(copy.output, at);
    }
    Ok(copies)
}

/// Every output reads a value, or silence, of its port's width.
fn check_outputs(
    topology: &Topology,
    draft: &Draft,
) -> Result<Vec<ValueId<AudioSignal>>, VerifyError> {
    let mut values = Vec::new();
    for output in &draft.program.outputs {
        let declaration = topology
            .declaration(output.node)
            .expect("an output, checked above");
        let expected = declaration
            .audio_inputs()
            .iter()
            .next()
            .map_or(ChannelCount::EMPTY, |(_, map)| map.channels());
        let found = match output.value {
            Input::Value(value) => {
                let width =
                    draft
                        .program
                        .audio
                        .get(value)
                        .ok_or(VerifyError::UnknownOutputValue {
                            output: output.node,
                            value,
                        })?;
                values.push(value);
                width
            }
            Input::Silence(width) => width,
        };
        if found != expected {
            return Err(VerifyError::OutputWidth {
                output: output.node,
                expected,
                found,
            });
        }
    }
    Ok(values)
}
