# The tutti-graph Contributor Guide

This guide is for the people who change the graph. The [Reference](../../reference/src/README.md) says what the library shall
do; this guide says how it is built, why it is shaped as it is, and how to test a change.

- **The crates and their layering** names the seven crates, what each holds and which way their dependencies point.
- **The general problem** states the optimisation problem the compiler solves and the simplifications this design makes to
  solve it, so a later design can lift one at a time.
- **Strategies, the board and measurements** explain how a strategy is chosen and what the figures are.
- **How to test** gives the rules every test follows, and the benches, the loom models and the allocation gate.
- **What is not proven** lists what the tests and the verifier do not cover, and the deferred items.
- **Decisions** records the owner's decided and retired items, with their dates.

The API of each crate is in its `//!` rustdoc, and each crate's README links to the chapters that cover it.
