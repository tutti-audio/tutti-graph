//! The last two checks: the delays are the ones the timing needs, and every port and output reads
//! what its wires give.

use super::AnyValueId;
use super::derive::{GraphFacts, output_line, output_port};
use super::{
    AnyLineSource, Dataflow, DelayKey, SignalChecks, VerifyError, sink_input, source_value,
};
use crate::plan::Draft;
use crate::program::{Input, NodeCall, Operation, PortValues, ValueId};
use crate::signal::{AudioLineSource, AudioSignal, EventSignal};
use crate::taskgraph::OperationId;
use crate::topology::Topology;
use crate::topology::ends::End;
use crate::wire::{NodeKey, Port};
use std::collections::BTreeSet;
use tutti_graph_node::Declaration;
use tutti_units::Samples;

/// A delay is at every wire and output whose slack is positive, of that length, and nowhere else.
pub(super) fn check_delays(derived: &GraphFacts, dataflow: &Dataflow) -> Result<(), VerifyError> {
    check_delays_of::<AudioSignal>(derived, dataflow)?;
    check_delays_of::<EventSignal>(derived, dataflow)
}

fn check_delays_of<K: SignalChecks>(
    derived: &GraphFacts,
    dataflow: &Dataflow,
) -> Result<(), VerifyError> {
    let needed = &K::delay_needs(derived).needed;
    let delays = &K::facts(dataflow).delays;
    if let Some(&DelayKey { line, length, .. }) =
        needed.iter().find(|key| !delays.contains_key(*key))
    {
        return Err(VerifyError::MissingDelay {
            line: K::any_line_source(line),
            length: Samples::new(length),
        });
    }
    if let Some((&DelayKey { line, length, .. }, delay)) =
        delays.iter().find(|(key, _)| !needed.contains(*key))
    {
        return Err(VerifyError::ExtraDelay {
            operation_id: delay.operation_id,
            line: K::any_line_source(line),
            length: Samples::new(length),
        });
    }
    Ok(())
}

/// Every sink of every node and every output reads what its wires give, and every sum and copy is
/// one that some port reads.
pub(super) fn check(
    topology: &Topology,
    draft: &Draft,
    derived: &GraphFacts,
    dataflow: &Dataflow,
) -> Result<(), VerifyError> {
    let mut wiring = Wiring {
        topology,
        draft,
        derived,
        dataflow,
        claimed: BTreeSet::new(),
    };
    for (node, declaration) in topology.nodes() {
        wiring.check_node(node, declaration)?;
    }
    for output in &draft.program.outputs {
        wiring.check_output(output.node, output.value)?;
    }
    wiring.check_all_claimed()
}

struct Wiring<'a> {
    topology: &'a Topology,
    draft: &'a Draft,
    derived: &'a GraphFacts,
    dataflow: &'a Dataflow,
    /// The sums and copies some port reads.
    claimed: BTreeSet<OperationId>,
}

impl Wiring<'_> {
    /// Every sink of the node `node`, whose declaration is `declaration`, reads what its wires
    /// give.
    fn check_node(&mut self, node: NodeKey, declaration: &Declaration) -> Result<(), VerifyError> {
        let operation_id = self.dataflow.call_operations[&node];
        let Some(Operation::Call(call)) = self.draft.tasks.operation(operation_id) else {
            unreachable!("call_operations names a NodeCall");
        };
        for sink in AudioSignal::sinks(declaration) {
            let silence = AudioSignal::silence(declaration, sink);
            self.check_sink::<AudioSignal>(operation_id, call, &call.audio, sink, silence)?;
        }
        for sink in EventSignal::sinks(declaration) {
            self.check_sink::<EventSignal>(operation_id, call, &call.events, sink, ())?;
        }
        Ok(())
    }

    /// Every sum and copy is one that some port read.
    fn check_all_claimed(&self) -> Result<(), VerifyError> {
        for (operation_id, operation) in self.draft.tasks.operations() {
            let unclaimed = !self.claimed.contains(&operation_id);
            match operation {
                Operation::SumAudio(_) | Operation::SumEvents(_) if unclaimed => {
                    return Err(VerifyError::UnclaimedSum { operation_id });
                }
                Operation::CopyAudio(_) | Operation::CopyEvents(_) if unclaimed => {
                    return Err(VerifyError::UnclaimedCopy { operation_id });
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The value a wire from `from` to `to` brings: the source's value, or its delay when the wire
    /// has slack.
    fn value_of<K: SignalChecks>(
        &self,
        from: Port<K::SourceEnd>,
        to: Port<K::SinkEnd>,
    ) -> Result<ValueId<K>, VerifyError> {
        let slack = self.derived.wire_slack(K::wire_between(from, to));
        if slack == 0 {
            let operation_id = self.dataflow.call_operations[&from.node];
            let Some(Operation::Call(call)) = self.draft.tasks.operation(operation_id) else {
                unreachable!("call_operations names a NodeCall");
            };
            return Ok(source_value(call.ports::<K>(), from.index)
                .expect("the well-formedness check counted the ports"));
        }
        self.delay_value::<K>(DelayKey {
            line: K::line_of_source(from),
            length: slack,
            generations: K::wire_generations(self.derived, from, to),
        })
    }

    /// The value of the delay `key`.
    fn delay_value<K: SignalChecks>(&self, key: DelayKey<K>) -> Result<ValueId<K>, VerifyError> {
        let DelayKey { line, length, .. } = key;
        K::facts(self.dataflow)
            .delays
            .get(&key)
            .map(|delay| delay.output)
            .ok_or(VerifyError::MissingDelay {
                line: K::any_line_source(line),
                length: Samples::new(length),
            })
    }

    /// The sum of the sink `port`, which adds `expected` in that order.
    fn sum_value<K: SignalChecks>(
        &mut self,
        port: Port<K::SinkEnd>,
        expected: &[ValueId<K>],
    ) -> Result<ValueId<K>, VerifyError> {
        let operation_id = *K::facts(self.dataflow).sums.get(&port).ok_or_else(|| {
            let (port_kind, position) = port.index.port();
            VerifyError::MissingSum {
                node: port.node,
                port_kind,
                position,
            }
        })?;
        let sum = self
            .draft
            .tasks
            .operation(operation_id)
            .and_then(Operation::as_sum::<K>)
            .expect("sums names a sum of this signal");
        if *sum.inputs != *expected {
            return Err(VerifyError::WrongSumInputs {
                operation_id,
                expected: expected.iter().copied().map(AnyValueId::from).collect(),
                found: sum.inputs.iter().copied().map(AnyValueId::from).collect(),
            });
        }
        self.claimed.insert(operation_id);
        Ok(sum.output)
    }

    /// What the sink `port` should read: what its wires bring in source order, then what its
    /// draining wires deliver: silence with none, the one value, or their sum.
    fn expected<K: SignalChecks>(
        &mut self,
        port: Port<K::SinkEnd>,
        silence: K::Silence,
    ) -> Result<Input<K>, VerifyError> {
        let mut values: Vec<ValueId<K>> = K::sources(self.topology, port)
            .into_iter()
            .map(|from| self.value_of::<K>(from, port))
            .collect::<Result<_, _>>()?;
        for key in K::draining_delays(self.topology, self.derived, port) {
            values.push(self.delay_value::<K>(key)?);
        }
        Ok(match values.as_slice() {
            [] => Input::Silence(silence),
            &[value] => Input::Value(value),
            _ => Input::Value(self.sum_value::<K>(port, &values)?),
        })
    }

    /// What `found`, the input of an in-place port, reads through the copy that made it: the copy's
    /// input, which is claimed. `found` itself when it is no copy's output.
    fn through_copy<K: SignalChecks>(&mut self, found: Input<K>) -> Input<K> {
        let Input::Value(value) = found else {
            return found;
        };
        let Some(&copy_at) = K::facts(self.dataflow).copies.get(&value) else {
            return found;
        };
        let copy = self
            .draft
            .tasks
            .operation(copy_at)
            .and_then(Operation::as_copy::<K>)
            .expect("copies names a copy");
        self.claimed.insert(copy_at);
        copy.input
    }

    /// The sink `sink` of the call `at` reads what its wires give. An in-place port reads through a
    /// copy when its input is the output of one.
    fn check_sink<K: SignalChecks>(
        &mut self,
        operation_id: OperationId,
        call: &NodeCall,
        ports: &PortValues<K>,
        sink: K::SinkEnd,
        silence: K::Silence,
    ) -> Result<(), VerifyError> {
        let port = Port::new(call.node, sink);
        let expected = self.expected::<K>(port, silence)?;
        let found = sink_input(ports, sink).expect("the well-formedness check counted the ports");
        let (port_kind, position) = sink.port();
        let found = if super::is_in_place(port_kind) && found != expected {
            self.through_copy::<K>(found)
        } else {
            found
        };
        if found == expected {
            Ok(())
        } else {
            Err(VerifyError::WrongInput {
                operation_id,
                node: call.node,
                port_kind,
                position,
                expected: K::reading(expected),
                found: K::reading(found),
            })
        }
    }

    /// The output `output` reads what its wires give, through the delay its slack needs.
    fn check_output(
        &mut self,
        output: NodeKey,
        found: Input<AudioSignal>,
    ) -> Result<(), VerifyError> {
        let port: Port<tutti_graph_node::AudioSink> = output_port(self.topology, output).to_end();
        let width = self
            .topology
            .declaration(output)
            .map(|declaration| AudioSignal::silence(declaration, port.index))
            .expect("an output of the graph");
        let slack = self.derived.output_slack(output);
        let expected = match output_line(self.topology, output) {
            Some(line) if slack > 0 => self.delayed_output(port, line, slack)?,
            _ => self.expected::<AudioSignal>(port, width)?,
        };
        if found == expected {
            Ok(())
        } else {
            Err(VerifyError::WrongOutput {
                output,
                expected: AudioSignal::reading(expected),
                found: AudioSignal::reading(found),
            })
        }
    }

    /// What the output whose sink is `port` reads when it has slack: the delay of `slack` frames on
    /// `line`. An output with several wires reads the delay of the sum of its wires, which is
    /// checked here.
    fn delayed_output(
        &mut self,
        port: Port<tutti_graph_node::AudioSink>,
        line: AudioLineSource,
        slack: usize,
    ) -> Result<Input<AudioSignal>, VerifyError> {
        if let AudioLineSource::Output(_) = line {
            let values: Vec<ValueId<AudioSignal>> = AudioSignal::sources(self.topology, port)
                .into_iter()
                .map(|from| self.value_of::<AudioSignal>(from, port))
                .collect::<Result<_, _>>()?;
            self.sum_value::<AudioSignal>(port, &values)?;
        }
        let delay = self
            .dataflow
            .audio
            .delays
            .get(&DelayKey {
                line,
                length: slack,
                generations: (),
            })
            .ok_or(VerifyError::MissingDelay {
                line: AnyLineSource::Audio(line),
                length: Samples::new(slack),
            })?;
        Ok(Input::Value(delay.output))
    }
}
