//! The first check: the draft is well formed and agrees with the declarations and the rates.

use super::derive::GraphFacts;
use super::{
    AnyValueId, Dataflow, DelayKey, DelayRecord, Delays, SignalChecks, SignalFacts, ValueAccess,
    VerifyError,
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
    let call_operations = check_calls(topology, draft)?;
    let audio = collect_accesses::<AudioSignal>(draft)?;
    let events = collect_accesses::<EventSignal>(draft)?;
    check_call_ports(topology, draft, derived)?;
    let audio_sums = check_sums::<AudioSignal>(draft)?;
    let event_sums = check_sums::<EventSignal>(draft)?;
    let audio_delays = check_delays_well_formed::<AudioSignal>(draft, derived)?;
    let event_delays = check_delays_well_formed::<EventSignal>(draft, derived)?;
    let audio_copies = check_copies::<AudioSignal>(draft)?;
    let event_copies = check_copies::<EventSignal>(draft)?;
    let output_values = check_outputs(topology, draft)?;
    Ok(Dataflow {
        audio: SignalFacts {
            access: audio,
            delays: audio_delays,
            sums: audio_sums,
            copies: audio_copies,
        },
        events: SignalFacts {
            access: events,
            delays: event_delays,
            sums: event_sums,
            copies: event_copies,
        },
        call_operations,
        output_values,
    })
}

/// The ports of every `NodeCall` have the counts and sizes its node's declaration needs.
fn check_call_ports(
    topology: &Topology,
    draft: &Draft,
    derived: &GraphFacts,
) -> Result<(), VerifyError> {
    for (operation_id, operation) in draft.tasks.operations() {
        if let Operation::Call(call) = operation {
            let declaration = topology
                .declaration(call.node)
                .expect("a node, checked above");
            check_audio_ports(draft, operation_id, call, declaration)?;
            check_event_ports(draft, operation_id, call, declaration, derived)?;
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
fn check_arena<K: SignalChecks>(draft: &Draft) -> Result<(), VerifyError> {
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
fn check_calls(
    topology: &Topology,
    draft: &Draft,
) -> Result<BTreeMap<NodeKey, OperationId>, VerifyError> {
    let mut call_operations = BTreeMap::new();
    for (operation_id, operation) in draft.tasks.operations() {
        let Operation::Call(call) = operation else {
            continue;
        };
        if topology.declaration(call.node).is_none() || topology.is_output(call.node) {
            return Err(VerifyError::UnknownNode {
                operation_id,
                node: call.node,
            });
        }
        if let Some(first) = call_operations.insert(call.node, operation_id) {
            return Err(VerifyError::DuplicateNodeCall {
                node: call.node,
                first,
                second: operation_id,
            });
        }
    }
    if let Some((node, _)) = topology
        .nodes()
        .find(|(node, _)| !call_operations.contains_key(node))
    {
        return Err(VerifyError::MissingNodeCall { node });
    }
    Ok(call_operations)
}

/// The writer and readers of every value: every id is in range and every value has one writer.
fn collect_accesses<K: SignalChecks>(draft: &Draft) -> Result<ValueAccess<K>, VerifyError> {
    let count = K::sizes(draft).len();
    let mut writer: Vec<Option<OperationId>> = vec![None; count];
    let mut readers: Vec<Vec<OperationId>> = vec![Vec::new(); count];
    let unknown = |operation_id, value: ValueId<K>| VerifyError::UnknownValue {
        operation_id,
        value: AnyValueId::from(value),
    };
    for (operation_id, operation) in draft.tasks.operations() {
        for value in operation.reads::<K>() {
            readers
                .get_mut(value.get() as usize)
                .ok_or_else(|| unknown(operation_id, value))?
                .push(operation_id);
        }
        for value in operation.writes::<K>() {
            let slot = writer
                .get_mut(value.get() as usize)
                .ok_or_else(|| unknown(operation_id, value))?;
            if let Some(first) = slot.replace(operation_id) {
                return Err(VerifyError::DuplicateWriter {
                    value: AnyValueId::from(value),
                    first,
                    second: operation_id,
                });
            }
        }
    }
    let writer = writer
        .into_iter()
        .enumerate()
        .map(|(value, operation_id)| {
            operation_id.ok_or(VerifyError::MissingWriter {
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

/// The size each port of one kind of a node call needs, and the kind's name in errors.
struct Expected {
    kind: PortKind,
    sizes: Vec<u64>,
}

/// What a node call's ports of one signal need: inputs (`None` where an input's size is its
/// writer's), outputs and in-place ports.
struct Needs {
    inputs: Expected,
    check_inputs: bool,
    outputs: Expected,
    in_place: Expected,
}

fn check_audio_ports(
    draft: &Draft,
    operation_id: OperationId,
    call: &NodeCall,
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
    check_ports(draft, operation_id, call.node, &call.audio, &needs)
}

fn check_event_ports(
    draft: &Draft,
    operation_id: OperationId,
    call: &NodeCall,
    declaration: &Declaration,
    derived: &GraphFacts,
) -> Result<(), VerifyError> {
    let rate = |source: EventSource| derived.source_rate(Port::new(call.node, source)).get();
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
    check_ports(draft, operation_id, call.node, &call.events, &needs)
}

/// The ports of one signal of a node call have the counts and sizes the declaration needs. The
/// input of an in-place port is no larger than its output, and as large for audio.
fn check_ports<K: SignalChecks>(
    draft: &Draft,
    operation_id: OperationId,
    node: NodeKey,
    ports: &PortValues<K>,
    needs: &Needs,
) -> Result<(), VerifyError> {
    let count = |expected: &Expected, found: usize| {
        if expected.sizes.len() == found {
            Ok(())
        } else {
            Err(VerifyError::NodeCallPortCount {
                operation_id,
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
            Err(VerifyError::NodeCallPortSize {
                operation_id,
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
            K::value_size(draft, value),
        )?;
    }
    for (position, (&expected, port)) in
        needs.in_place.sizes.iter().zip(&ports.in_place).enumerate()
    {
        let output = K::value_size(draft, port.output);
        size(needs.in_place.kind, position, expected, output)?;
        check_in_place_fit::<K>(
            draft,
            operation_id,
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

/// Which in-place port of a node call: its kind and its position among the ports of that kind.
struct InPlacePort {
    kind: PortKind,
    position: usize,
}

/// The input of the in-place `port` is no larger than its output, and as large for audio.
fn check_in_place_fit<K: SignalChecks>(
    draft: &Draft,
    operation_id: OperationId,
    node: NodeKey,
    which: InPlacePort,
    port: &InPlace<K>,
) -> Result<(), VerifyError> {
    let input = K::value_size(draft, port.input);
    let output = K::value_size(draft, port.output);
    let fits = match K::SIGNAL {
        Signal::Audio => input == output,
        Signal::Event => input <= output,
    };
    if fits {
        Ok(())
    } else {
        Err(VerifyError::InPlaceSize {
            operation_id,
            node,
            port_kind: which.kind,
            position: which.position,
            input,
            output,
        })
    }
}

fn check_operation_size<K: SignalChecks>(
    operation_id: OperationId,
    expected: u64,
    found: u64,
) -> Result<(), VerifyError> {
    if expected == found {
        Ok(())
    } else {
        Err(VerifyError::OperationSize {
            operation_id,
            signal: K::SIGNAL,
            expected,
            found,
        })
    }
}

/// Every sum writes the size of what it adds, and no two sums fill one sink.
///
/// An audio sum adds values of its own width; an event sum holds as many slots as its inputs
/// together.
fn check_sums<K: SignalChecks>(
    draft: &Draft,
) -> Result<BTreeMap<K::Sink, OperationId>, VerifyError> {
    let mut sums = BTreeMap::new();
    for (operation_id, operation) in draft.tasks.operations() {
        let Some(sum) = operation.as_sum::<K>() else {
            continue;
        };
        let found = K::value_size(draft, sum.output);
        match K::SIGNAL {
            Signal::Audio => {
                for &input in &sum.inputs {
                    check_operation_size::<K>(operation_id, found, K::value_size(draft, input))?;
                }
            }
            Signal::Event => {
                let total = sum.inputs.iter().fold(0u64, |total, &input| {
                    total.saturating_add(K::value_size(draft, input))
                });
                check_operation_size::<K>(operation_id, total, found)?;
            }
        }
        if let Some(first) = sums.insert(sum.port, operation_id) {
            return Err(VerifyError::DuplicateSum {
                signal: K::SIGNAL,
                first,
                second: operation_id,
            });
        }
    }
    Ok(sums)
}

/// Every delay reads a line the graph needs, within its length, writes the size of what it
/// delivers, and no two read one line the same length back for the same plans.
fn check_delays_well_formed<K: SignalChecks>(
    draft: &Draft,
    derived: &GraphFacts,
) -> Result<Delays<K>, VerifyError> {
    let mut delays: Delays<K> = BTreeMap::new();
    for (operation_id, operation) in draft.tasks.operations() {
        let Some(delay) = operation.as_delay::<K>() else {
            continue;
        };
        let line =
            K::delay_needs(derived)
                .lines
                .get(delay.line)
                .ok_or(VerifyError::UnknownLine {
                    operation_id,
                    line: K::any_line_source(delay.line),
                })?;
        if delay.length > line.length {
            return Err(VerifyError::DelayPastLine {
                operation_id,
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
        check_operation_size::<K>(
            operation_id,
            K::delay_size(derived, key),
            K::value_size(draft, delay.output),
        )?;
        let record = DelayRecord {
            operation_id,
            output: delay.output,
        };
        if let Some(first) = delays.insert(key, record) {
            return Err(VerifyError::DuplicateDelay {
                line: K::any_line_source(delay.line),
                length: delay.length,
                first: first.operation_id,
                second: operation_id,
            });
        }
    }
    Ok(delays)
}

/// Every copy writes the size of what it copies.
fn check_copies<K: SignalChecks>(
    draft: &Draft,
) -> Result<BTreeMap<ValueId<K>, OperationId>, VerifyError> {
    let mut copies = BTreeMap::new();
    for (operation_id, operation) in draft.tasks.operations() {
        let Some(copy) = operation.as_copy::<K>() else {
            continue;
        };
        check_operation_size::<K>(
            operation_id,
            K::input_size(draft, copy.input),
            K::value_size(draft, copy.output),
        )?;
        copies.insert(copy.output, operation_id);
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
