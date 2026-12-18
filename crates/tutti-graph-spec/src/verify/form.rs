//! Check 1: ids, writers, the processes, the output list, sizes, delay sites and the task count.

use super::{Dataflow, ValueAccess, VerifyError, id_number, program_operations};
use crate::graph::Graph;
use crate::plan::{Buffers, Draft};
use crate::program::{Delay, DelaySite, Operation, OperationId, Process, Program, Sum, ValueId};
use crate::signal::{AudioSignal, EventSignal, SignalKind};
use crate::wire::{NodeKey, Wire};
use core::marker::PhantomData;
use std::collections::BTreeMap;
use tutti_graph_node::{Declaration, EventCapacity, PortKind};

/// Check 1: ids, writers, the processes, the output list, sizes, delay sites and the task count of
/// the stages. Returns the dataflow the draft's program describes.
pub(super) fn check_form(graph: &Graph, draft: &Draft) -> Result<Dataflow, VerifyError> {
    let program = &draft.program;
    let stage_of_task = stage_of_each_task(draft)?;
    check_one_entry_per_output(graph, program)?;
    check_every_value_is_in_a_buffer_of_its_size(&program.audio_widths, &draft.audio)?;
    check_every_value_is_in_a_buffer_of_its_size(&program.event_capacities, &draft.events)?;
    let accesses = read_accesses(program)?;
    check_one_process_per_node(graph, program)?;
    check_every_process_agrees_with_its_declaration(graph, draft)?;
    check_every_sum_agrees(program)?;
    check_every_delay_is_at_a_distinct_site_of_the_graph(graph, program)?;
    check_every_delay_moves_a_value_into_one_of_its_size(program)?;
    let output_values = check_every_output_reads_a_value_of_its_width(graph, draft)?;
    accesses.into_dataflow(stage_of_task, output_values)
}

/// The stage of each task, or the error if the stages count a different number of tasks than the
/// program has. The tasks are listed in the order they run, so the stage ends say which stage
/// each belongs to.
fn stage_of_each_task(draft: &Draft) -> Result<Vec<usize>, VerifyError> {
    let program_tasks = draft.program.tasks.len();
    let stage_tasks = draft.stages.num_tasks();
    if program_tasks != stage_tasks {
        return Err(VerifyError::TaskCountMismatch {
            program_tasks,
            stage_tasks,
        });
    }
    let mut stage_of_task = vec![0; program_tasks];
    for stage in 0..draft.stages.num_stages() {
        if let Some(tasks) = draft.stages.tasks_in_stage(stage) {
            stage_of_task[tasks].fill(stage);
        }
    }
    Ok(stage_of_task)
}

/// Checks that the program has one entry for each output of the `Graph`, in key order.
fn check_one_entry_per_output(graph: &Graph, program: &Program) -> Result<(), VerifyError> {
    let entry_keys = program.output_values.iter().map(|&(node, _)| node);
    let output_keys = graph.outputs().map(|(node, _)| node);
    if entry_keys.eq(output_keys) {
        Ok(())
    } else {
        Err(VerifyError::OutputKeyMismatch)
    }
}

/// The buffer size of `value` as a number, or zero past the last value.
fn buffer_size_of_value<K: SignalKind>(buffer_sizes: &[K::BufferSize], value: ValueId<K>) -> usize {
    buffer_sizes
        .get(value.get() as usize)
        .map_or(0, |size| K::buffer_size_to_usize(*size))
}

/// Checks that the buffers map each value to a buffer that exists and has the value's size.
/// `value_sizes` is the size of each value, by [`ValueId`].
fn check_every_value_is_in_a_buffer_of_its_size<K: SignalKind>(
    value_sizes: &[K::BufferSize],
    buffers: &Buffers<K>,
) -> Result<(), VerifyError> {
    let signal = K::SIGNAL;
    if buffers.buffer_of_value.len() != value_sizes.len() {
        return Err(VerifyError::ValueBufferCount {
            signal,
            values: value_sizes.len(),
            buffer_entries: buffers.buffer_of_value.len(),
        });
    }
    for (position, (buffer, value_size)) in
        buffers.buffer_of_value.iter().zip(value_sizes).enumerate()
    {
        let value = id_number(position);
        let Some(buffer_size) = buffers.buffer_sizes.get(buffer.get() as usize) else {
            return Err(VerifyError::UnknownBuffer {
                signal,
                value,
                buffer: buffer.get(),
            });
        };
        if buffer_size != value_size {
            return Err(VerifyError::BufferSize {
                signal,
                value,
                buffer: buffer.get(),
                expected: K::buffer_size_to_usize(*value_size),
                found: K::buffer_size_to_usize(*buffer_size),
            });
        }
    }
    Ok(())
}

/// Who writes and who reads each value, before every value is known to have a writer.
struct Accesses {
    audio_writers: Vec<Option<OperationId>>,
    audio_readers: Vec<Vec<OperationId>>,
    event_writers: Vec<Option<OperationId>>,
    event_readers: Vec<Vec<OperationId>>,
}

impl Accesses {
    /// The dataflow of the program, with the task stages and the output values: fails with the
    /// first value that has no writer.
    fn into_dataflow(
        self,
        stage_of_task: Vec<usize>,
        output_values: Vec<ValueId<AudioSignal>>,
    ) -> Result<Dataflow, VerifyError> {
        Ok(Dataflow {
            stage_of_task,
            audio: ValueAccess {
                writer: every_value_has_a_writer::<AudioSignal>(self.audio_writers)?,
                readers: self.audio_readers,
                signal: PhantomData,
            },
            events: ValueAccess {
                writer: every_value_has_a_writer::<EventSignal>(self.event_writers)?,
                readers: self.event_readers,
                signal: PhantomData,
            },
            output_values,
        })
    }
}

/// Reads who writes and who reads each value of `program`, and checks that every id is in range
/// and that no value has two writers.
fn read_accesses(program: &Program) -> Result<Accesses, VerifyError> {
    let audio_count = program.audio_widths.len();
    let event_count = program.event_capacities.len();
    let mut accesses = Accesses {
        audio_writers: vec![None; audio_count],
        audio_readers: vec![Vec::new(); audio_count],
        event_writers: vec![None; event_count],
        event_readers: vec![Vec::new(); event_count],
    };
    for item in program_operations(program) {
        let at = item.id;
        match item.operation {
            Operation::Process(process) => {
                for &value in process.audio.inputs.iter().flatten() {
                    add_reader(&mut accesses.audio_readers, value, at)?;
                }
                for &value in process.events.inputs.iter().flatten() {
                    add_reader(&mut accesses.event_readers, value, at)?;
                }
                for &value in &process.audio.outputs {
                    set_writer(&mut accesses.audio_writers, value, at)?;
                }
                for &value in &process.events.outputs {
                    set_writer(&mut accesses.event_writers, value, at)?;
                }
            }
            Operation::SumAudio(sum) => {
                for &value in &sum.inputs {
                    add_reader(&mut accesses.audio_readers, value, at)?;
                }
                set_writer(&mut accesses.audio_writers, sum.output, at)?;
            }
            Operation::SumEvents(sum) => {
                for &value in &sum.inputs {
                    add_reader(&mut accesses.event_readers, value, at)?;
                }
                set_writer(&mut accesses.event_writers, sum.output, at)?;
            }
            Operation::DelayAudio(delay) => {
                add_reader(&mut accesses.audio_readers, delay.input, at)?;
                set_writer(&mut accesses.audio_writers, delay.output, at)?;
            }
            Operation::DelayEvents(delay) => {
                add_reader(&mut accesses.event_readers, delay.input, at)?;
                set_writer(&mut accesses.event_writers, delay.output, at)?;
            }
        }
    }
    Ok(accesses)
}

/// Records that `at` reads `value`, or fails if the program has no such value.
fn add_reader<K: SignalKind>(
    readers: &mut [Vec<OperationId>],
    value: ValueId<K>,
    at: OperationId,
) -> Result<(), VerifyError> {
    let Some(readers_of_value) = readers.get_mut(value.get() as usize) else {
        return Err(VerifyError::UnknownValue {
            at,
            signal: K::SIGNAL,
            value: value.get(),
        });
    };
    readers_of_value.push(at);
    Ok(())
}

/// Records that `at` writes `value`, or fails if the program has no such value or another
/// operation already writes it.
fn set_writer<K: SignalKind>(
    writers: &mut [Option<OperationId>],
    value: ValueId<K>,
    at: OperationId,
) -> Result<(), VerifyError> {
    let Some(writer) = writers.get_mut(value.get() as usize) else {
        return Err(VerifyError::UnknownValue {
            at,
            signal: K::SIGNAL,
            value: value.get(),
        });
    };
    if let Some(first) = *writer {
        return Err(VerifyError::DuplicateWriter {
            signal: K::SIGNAL,
            value: value.get(),
            first,
            second: at,
        });
    }
    *writer = Some(at);
    Ok(())
}

/// The writer of each value of signal `K`, or the first value with none.
fn every_value_has_a_writer<K: SignalKind>(
    writers: Vec<Option<OperationId>>,
) -> Result<Vec<OperationId>, VerifyError> {
    let mut writer_of_value = Vec::with_capacity(writers.len());
    for (position, writer) in writers.into_iter().enumerate() {
        let Some(writer) = writer else {
            return Err(VerifyError::MissingWriter {
                signal: K::SIGNAL,
                value: id_number(position),
            });
        };
        writer_of_value.push(writer);
    }
    Ok(writer_of_value)
}

/// The declaration of the node `node`, or `None` for an output or a key the `Graph` lacks.
fn declaration_of_node(graph: &Graph, node: NodeKey) -> Option<&Declaration> {
    graph.declaration(node).filter(|_| !graph.is_output(node))
}

/// Checks that each `Process` is of a node of the `Graph`, that no node has two, and that every
/// node has one.
fn check_one_process_per_node(graph: &Graph, program: &Program) -> Result<(), VerifyError> {
    let mut process_of_node: BTreeMap<NodeKey, OperationId> = BTreeMap::new();
    for item in program_operations(program) {
        let Operation::Process(process) = item.operation else {
            continue;
        };
        if declaration_of_node(graph, process.node).is_none() {
            return Err(VerifyError::UnknownNode {
                at: item.id,
                node: process.node,
            });
        }
        if let Some(first) = process_of_node.insert(process.node, item.id) {
            return Err(VerifyError::DuplicateProcess {
                node: process.node,
                first,
                second: item.id,
            });
        }
    }
    for (node, _) in graph.nodes() {
        if !process_of_node.contains_key(&node) {
            return Err(VerifyError::MissingProcess { node });
        }
    }
    Ok(())
}

/// Checks each `Process` against its node's declaration: the number of ports of each kind and the
/// size of each port's value.
fn check_every_process_agrees_with_its_declaration(
    graph: &Graph,
    draft: &Draft,
) -> Result<(), VerifyError> {
    let silence_width = draft.silence_width.count();
    for item in program_operations(&draft.program) {
        let Operation::Process(process) = item.operation else {
            continue;
        };
        let Some(declaration) = declaration_of_node(graph, process.node) else {
            continue;
        };
        let at = item.id;
        check_port_counts(at, process, declaration)?;
        check_audio_input_widths(&draft.program, at, process, declaration, silence_width)?;
        check_audio_output_widths(&draft.program, at, process, declaration)?;
        check_event_output_capacities(&draft.program, at, process, declaration)?;
    }
    Ok(())
}

/// Checks that `process` has as many ports of each kind as `declaration`.
fn check_port_counts(
    at: OperationId,
    process: &Process,
    declaration: &Declaration,
) -> Result<(), VerifyError> {
    let node = process.node;
    check_port_count(
        at,
        node,
        PortKind::AudioInput,
        declaration.audio_inputs().len(),
        process.audio.inputs.len(),
    )?;
    check_port_count(
        at,
        node,
        PortKind::AudioOutput,
        declaration.audio_outputs().len(),
        process.audio.outputs.len(),
    )?;
    check_port_count(
        at,
        node,
        PortKind::EventInput,
        declaration.event_inputs().len(),
        process.events.inputs.len(),
    )?;
    check_port_count(
        at,
        node,
        PortKind::EventOutput,
        declaration.event_outputs().len(),
        process.events.outputs.len(),
    )
}

/// Checks that the `process` at `at` has `expected` ports of `port_kind`, as it has `found`.
fn check_port_count(
    at: OperationId,
    node: NodeKey,
    port_kind: PortKind,
    expected: usize,
    found: usize,
) -> Result<(), VerifyError> {
    if expected == found {
        Ok(())
    } else {
        Err(VerifyError::ProcessPortCount {
            at,
            node,
            port_kind,
            expected,
            found,
        })
    }
}

/// Checks that each audio input port reads a value of its channel map's width, or the silence
/// buffer if it has no wire, which must be at least as wide.
fn check_audio_input_widths(
    program: &Program,
    at: OperationId,
    process: &Process,
    declaration: &Declaration,
    silence_width: usize,
) -> Result<(), VerifyError> {
    let ports = declaration.audio_inputs().iter().zip(&process.audio.inputs);
    for (position, ((_, map), input)) in ports.enumerate() {
        let expected = map.channels().count();
        match input {
            None if silence_width < expected => {
                return Err(VerifyError::SilenceWidth {
                    at,
                    node: process.node,
                    position,
                    expected,
                    silence_width,
                });
            }
            Some(value) => {
                let found = buffer_size_of_value::<AudioSignal>(&program.audio_widths, *value);
                if found != expected {
                    return Err(VerifyError::ProcessPortBufferSize {
                        at,
                        node: process.node,
                        port_kind: PortKind::AudioInput,
                        position,
                        expected,
                        found,
                    });
                }
            }
            None => {}
        }
    }
    Ok(())
}

/// Checks that each audio output port writes a value of its channel map's width.
fn check_audio_output_widths(
    program: &Program,
    at: OperationId,
    process: &Process,
    declaration: &Declaration,
) -> Result<(), VerifyError> {
    let ports = declaration
        .audio_outputs()
        .iter()
        .zip(&process.audio.outputs);
    for (position, ((_, map), value)) in ports.enumerate() {
        let expected = map.channels().count();
        let found = buffer_size_of_value::<AudioSignal>(&program.audio_widths, *value);
        if found != expected {
            return Err(VerifyError::ProcessPortBufferSize {
                at,
                node: process.node,
                port_kind: PortKind::AudioOutput,
                position,
                expected,
                found,
            });
        }
    }
    Ok(())
}

/// Checks that each event output port writes a value of its capacity.
fn check_event_output_capacities(
    program: &Program,
    at: OperationId,
    process: &Process,
    declaration: &Declaration,
) -> Result<(), VerifyError> {
    let ports = declaration
        .event_outputs()
        .iter()
        .zip(&process.events.outputs);
    for (position, ((_, capacity), value)) in ports.enumerate() {
        let expected = capacity.get();
        let found = buffer_size_of_value::<EventSignal>(&program.event_capacities, *value);
        if found != expected {
            return Err(VerifyError::ProcessPortBufferSize {
                at,
                node: process.node,
                port_kind: PortKind::EventOutput,
                position,
                expected,
                found,
            });
        }
    }
    Ok(())
}

/// Checks that each sum's result has the width of its inputs (audio) or the total capacity of its
/// inputs (events), and that the total is a capacity.
fn check_every_sum_agrees(program: &Program) -> Result<(), VerifyError> {
    for item in program_operations(program) {
        match item.operation {
            Operation::SumAudio(sum) => check_audio_sum(&program.audio_widths, sum, item.id)?,
            Operation::SumEvents(sum) => check_event_sum(&program.event_capacities, sum, item.id)?,
            _ => {}
        }
    }
    Ok(())
}

/// Checks that an audio sum's inputs and result have one width.
fn check_audio_sum(
    widths: &[tutti_buffers::ChannelCount],
    sum: &Sum<AudioSignal>,
    at: OperationId,
) -> Result<(), VerifyError> {
    let expected = buffer_size_of_value::<AudioSignal>(widths, sum.output);
    for &input in &sum.inputs {
        let found = buffer_size_of_value::<AudioSignal>(widths, input);
        if found != expected {
            return Err(VerifyError::OperationBufferSize {
                at,
                signal: AudioSignal::SIGNAL,
                expected,
                found,
            });
        }
    }
    Ok(())
}

/// Checks that an event sum's result has the total capacity of its inputs, and that the total is a
/// capacity.
fn check_event_sum(
    capacities: &[EventCapacity],
    sum: &Sum<EventSignal>,
    at: OperationId,
) -> Result<(), VerifyError> {
    let mut total_events = 0usize;
    for &input in &sum.inputs {
        let capacity = buffer_size_of_value::<EventSignal>(capacities, input);
        total_events = total_events.saturating_add(capacity);
    }
    if total_events > EventCapacity::MAX.get() {
        return Err(VerifyError::EventSumCapacity { at, total_events });
    }
    let found = buffer_size_of_value::<EventSignal>(capacities, sum.output);
    if found == total_events {
        Ok(())
    } else {
        Err(VerifyError::OperationBufferSize {
            at,
            signal: EventSignal::SIGNAL,
            expected: total_events,
            found,
        })
    }
}

/// Checks that each delay op is at a site of its signal in the `Graph`, and that no two delay ops
/// are at one site.
fn check_every_delay_is_at_a_distinct_site_of_the_graph(
    graph: &Graph,
    program: &Program,
) -> Result<(), VerifyError> {
    let mut delay_at_site: BTreeMap<DelaySite, OperationId> = BTreeMap::new();
    for item in program_operations(program) {
        let (site, site_exists) = match item.operation {
            Operation::DelayAudio(delay) => (delay.site, audio_site_exists(graph, delay.site)),
            Operation::DelayEvents(delay) => (delay.site, event_site_exists(graph, delay.site)),
            _ => continue,
        };
        if !site_exists {
            return Err(VerifyError::UnknownDelaySite { at: item.id });
        }
        if let Some(first) = delay_at_site.insert(site, item.id) {
            return Err(VerifyError::DuplicateDelaySite {
                site,
                first,
                second: item.id,
            });
        }
    }
    Ok(())
}

/// Whether `site` is an audio wire of the `Graph`, or an audio input port of one of its outputs.
fn audio_site_exists(graph: &Graph, site: DelaySite) -> bool {
    match site {
        DelaySite::Wire(wire) => matches!(wire, Wire::Audio { .. }) && graph.contains_wire(wire),
        DelaySite::Output(port) => graph
            .declaration(port.node)
            .filter(|_| graph.is_output(port.node))
            .is_some_and(|declaration| declaration.audio_inputs().get(port.index).is_some()),
    }
}

/// Whether `site` is an event wire of the `Graph`. An output has no event port.
fn event_site_exists(graph: &Graph, site: DelaySite) -> bool {
    match site {
        DelaySite::Wire(wire) => matches!(wire, Wire::Event { .. }) && graph.contains_wire(wire),
        DelaySite::Output(_) => false,
    }
}

/// Checks that each delay op reads and writes values of one size.
fn check_every_delay_moves_a_value_into_one_of_its_size(
    program: &Program,
) -> Result<(), VerifyError> {
    for item in program_operations(program) {
        match item.operation {
            Operation::DelayAudio(delay) => {
                check_delay_sizes(&program.audio_widths, delay, item.id)?;
            }
            Operation::DelayEvents(delay) => {
                check_delay_sizes(&program.event_capacities, delay, item.id)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Checks that the value `delay` writes has the size of the value it reads.
fn check_delay_sizes<K: SignalKind>(
    value_sizes: &[K::BufferSize],
    delay: &Delay<K>,
    at: OperationId,
) -> Result<(), VerifyError> {
    let expected = buffer_size_of_value(value_sizes, delay.input);
    let found = buffer_size_of_value(value_sizes, delay.output);
    if found == expected {
        Ok(())
    } else {
        Err(VerifyError::OperationBufferSize {
            at,
            signal: K::SIGNAL,
            expected,
            found,
        })
    }
}

/// The audio value each output with a wire reads. Checks that each exists and has the width of the
/// output's channel map, and that an output with no wire is no wider than the silence buffer.
fn check_every_output_reads_a_value_of_its_width(
    graph: &Graph,
    draft: &Draft,
) -> Result<Vec<ValueId<AudioSignal>>, VerifyError> {
    let silence_width = draft.silence_width.count();
    let mut output_values = Vec::new();
    for (&(output, value), (_, declaration)) in
        draft.program.output_values.iter().zip(graph.outputs())
    {
        let expected = declaration
            .audio_inputs()
            .iter()
            .next()
            .map_or(0, |(_, map)| map.channels().count());
        match value {
            None => {
                if silence_width < expected {
                    return Err(VerifyError::OutputBufferSize {
                        output,
                        expected,
                        found: silence_width,
                    });
                }
            }
            Some(value) => {
                let Some(width) = draft.program.audio_widths.get(value.get() as usize) else {
                    return Err(VerifyError::UnknownOutputValue {
                        output,
                        value: value.get(),
                    });
                };
                if width.count() != expected {
                    return Err(VerifyError::OutputBufferSize {
                        output,
                        expected,
                        found: width.count(),
                    });
                }
                output_values.push(value);
            }
        }
    }
    Ok(output_values)
}
