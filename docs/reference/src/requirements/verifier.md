# 4.4 The verifier

<a id="s4-4"></a>

These rules bind `Plan::verify`, the check that stands between the compiler and the audio thread. A draft it refuses is
never played: the commit returns the error and the old plan keeps running.

<a id="r26"></a>**R26.** `verify` shall run in every compile and every commit, in every build, release included.

It shall be implemented independently of the strategies and `lower`: it derives every access from the draft alone, and
its timing check derives arrivals and rates from the graph's wires and Declarations by its own passes (it never reads
`Topology::timing` or `Topology::event_rates`).

It lives in `tutti-graph-spec`, which does not depend on `plan`, so its code cannot name an item of the compiler; the
items `spec` shares with the compiler (`Topology::timing`, `node_keys`, `Wire::endpoints`) it avoids by discipline.

*Test:* by construction (the crate dependency); behaviour in `a_correct_plan_is_accepted` (`spec`).

<a id="r67"></a>**R67.** The only way to build a `Plan`, in any crate, shall be `Plan::verify(&Topology, &Lifetimes,
Draft)`. The wrapped field is private, `Plan` has no `From`, `Default`, `Deserialize`, `Deref` or other public
constructor, and offers its draft by reference.

`Instance::new` takes a `Plan`, so a draft the verifier refuses is never sent: the guarantee is on the value, not on the
caller.

*Test* (`spec`): `a_correct_plan_is_accepted`; `the_first_failing_check_is_the_error`; the type is by construction.

<a id="r110"></a>**R110.** The fifth check shall hold: every `NodeCall` input, sum, delay and output reads exactly what
the graph's wires determine (V5).

A sum in the wrong order, a wire that waits and reads the value of its source and not the delay, a port with several
wires that reads no sum, a sum no port has, two ports that read one sum and a port that reads the sum of another port
are refused by name.

*Test*
- (`spec` verify): `a_sum_in_the_wrong_order_is_refused`;
- `a_wire_that_waits_reads_the_delay_and_not_the_value_of_its_source`;
- `a_port_with_several_wires_that_reads_no_sum_is_refused`;
- `a_sum_that_no_port_has_is_refused`;
- `a_delay_of_another_wire_in_a_sum_is_refused`;
- `a_port_that_reads_the_sum_of_another_port_is_refused`;
- `an_input_that_reads_another_value_than_its_wire_gives_is_refused`;
- `an_output_that_reads_another_value_than_its_wire_gives_is_refused`.

<a id="r112"></a>**R112.** An input binding shall be `Input::Value(id)` or `Input::Silence(width)`. The verifier checks the width of a
`Silence` against the port's declaration, outputs included (an output with no wire has no site and reads silence).

*Test*
- (`spec` verify): `silence_of_the_wrong_width_is_refused`;
- `an_output_of_the_wrong_width_is_refused`;
- `an_output_with_no_wire_has_no_site_and_reads_silence`.

<a id="r147"></a>**R147.** `Plan::verify` shall derive the line table, the arrivals, the alignment and the silence width once, from the graph, and
the plan shall keep them ([D74](../model/plan.md#d74)). A draft shall store none of them, and no check shall compare a stored copy with its own
derivation; the renderer and the `Graph` read them from the plan.

*Test*
- (`spec` verify): `the_plan_derives_the_arrivals_the_alignment_and_the_lines_of_the_graph`;
- `the_silence_width_is_the_widest_port_or_value_of_the_graph`;
- `a_delay_on_a_line_the_graph_does_not_need_is_refused`;
- `a_delay_longer_than_its_line_is_refused`;
- `a_delay_of_the_wrong_length_leaves_the_needed_delay_missing`;
- `a_delay_nobody_needs_is_refused`.

<a id="r120"></a>**R120.** `Graph::add` shall return the `Declaration` of the node it added, so the caller reads its port indices ([D49](../model/node-interface.md#d49))
from the one copy of the node's shape. It takes any `impl Node<F>`; a boxed node is a node, so a node chosen at run time is
added as any other.

*Test:* none; by signature, `add(..) -> Result<Declaration, AddError<F>>`.

<a id="t7"></a>**T7 (what acceptance gives).** If `verify` accepts a draft then the storage is safe ([D20](../model/storage.md#d20)), every read follows its write
under the task graph's order, the sizes agree with the Declarations, every arrival, delay, line length and the alignment
equal what the graph gives, and the program is the graph's lowering. *Proof.*

Each conclusion is one check over the draft and the graph: V3 is [D20](../model/storage.md#d20), V2 is
[D14](../model/tasks.md#d14), V4 is 2.2 and [2.3](../model/delay-lines.md#s2-3), V5 is 2.4, V1 the rest; the checks
compute `≺`, the intervals, the arrivals and the lowering from the draft and the graph alone. ∎

[T5](../renderer/determinism.md#t5) combines [T7](verifier.md#t7) with X1 to X5.

*Test*
- (`spec`): `what_verify_accepts_simulates_like_the_serial_order` (a mutation property against a schedule simulator);
- `the_simulator_sees_a_clobber`;
- `the_simulator_sees_a_delay_that_runs_before_its_line_is_fed`;
- the checks' own tests ([3.3](../../../dev-guide/src/crates/errors.md#s3-3)).
