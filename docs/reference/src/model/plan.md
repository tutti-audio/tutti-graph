# 2.7 Draft and plan

<a id="s2-7"></a>

This chapter defines the two forms of a compiled graph. A *draft* is what the compiler wrote and nothing trusts. A *plan* is
a draft that passed [the five checks](checks.md), and only a plan is run.

Compiling the [diamond](diamond.md) makes a draft, and `Plan::verify` turns it into a plan or names what is wrong.

<a id="d22"></a>**D22 Draft.** `Draft { program, tasks, storage }`: plain `Send + Sync` data with no behaviour and no
`F`; nothing trusts it. A `Delay` records its delay length.

The compiler's choices in a draft are the partition into tasks and the order inside each, the task graph's edges, the
priorities, and the placement.

Everything else is forced by `G` up to the numbering of values: the operations, the ties and copies, the sizes, `val`,
the delay lengths and the port of each `Sum`. A mismatch in a forced field is a compiler bug.

The draft stores no line table, arrival, alignment or silence width: `Plan::verify` derives them once from the graph
([D74](plan.md#d74)). Two plans of one graph compiled under different weights have equal programs.

<a id="d41"></a>**D41 Plan.** `Plan` is a newtype of `Draft`, defined in `tutti-graph-spec`, whose only constructor is
`Plan::verify(&Topology, &Lifetimes, Draft)` ([R67](../requirements/verifier.md#r67)). A draft is a plan for `G` iff the
five checks hold.

It has no public field, no `From`, `Default`, `Deserialize` or `Deref`, and offers its draft by reference only
(`Plan::draft()`); it is `Clone`. It also keeps what `verify` derived from the graph ([D74](plan.md#d74)).

It has no `μ`, and `verify` takes none: a plan counts audio in planes and events in slots, so it holds for any largest
block. The rings and event lines, whose sizes depend on `μ`, are the renderer's
([R145](../requirements/compiler.md#r145)).

<a id="d74"></a>**D74 Derived values.** `Plan::verify` derives from the graph, once, what the graph gives and the draft does not carry, and the
plan keeps it:
- the arrival of each node and the alignment `A` (`Plan::arrival`, `Plan::alignment`);
- the line table of each signal (`Plan::audio_lines`, `Plan::event_lines`): for each line source, its length (the longest delay)
  and its size (a width, or the rate of the source);
- the width of the silence buffer (`Plan::silence_width`);
- the rate of each event source (`Plan::event_rate`, `Plan::event_rates`) and the releases of each node with a final
  call (`Plan::final_call`).

The checks that compare the draft with the graph (the delays a wire or an output needs, the sizes of values) compare it with these,
and the renderer reads them from the plan. So no value is stored twice, and no check holds a stored copy to its own derivation
([R147](../requirements/verifier.md#r147)).
