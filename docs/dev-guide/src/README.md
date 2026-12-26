# The tutti-graph Contributor Guide

This guide is for someone who knows Rust and is about to change the graph. It says how the code is built, why it is shaped
that way and how to test a change. What the library must do is in the [Reference](../../reference/src/README.md).

If you have not used the library, read the crate page of `tutti-graph` first. Then:

| To answer | Read |
|---|---|
| which crate holds what, and which may depend on which | [The crates and their layering](crates/overview.md) |
| what problem the compiler solves | [The general problem](general-problem.md) |
| what this design gave up to solve it simply | [The simplifications](simplifications.md) |
| how the compiler's choices were measured | [Strategies, the board and measurements](strategies/policy.md) |
| how to write and run a test | [How to test](testing.md) |
| what no test or check covers | [What is not proven](not-proven.md) |
| why a choice was made | [Decisions](decisions.md) |

The [diamond](../../reference/src/model/diamond.md), a graph of five boxes worked through by hand in the Reference, is the
quickest way into the whole design. The API of each crate is in its rustdoc.
