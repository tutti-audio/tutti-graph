# Summary

[The tutti-graph Reference](README.md)

# Introduction

- [Introduction](introduction/index.md)
  - [1.1 Purpose](introduction/purpose.md)
  - [1.2 Conventions](introduction/conventions.md)
  - [1.3 The minimality principle](introduction/minimality.md)
  - [1.4 Vocabulary](introduction/vocabulary.md)
  - [1.5 Notation](introduction/notation.md)
  - [1.6 Session, graph and node boundary](introduction/boundary.md)

# The model

- [2.1 The graph](model/graph.md)
- [2.2 The timing](model/timing.md)
- [2.3 Delay lines](model/delay-lines.md)
- [2.4 Values, operations and the program](model/program.md)
- [2.5 Tasks and the task graph](model/tasks.md)
- [2.6 Storage](model/storage.md)
- [2.7 Draft and plan](model/plan.md)
- [2.8 The five checks](model/checks.md)
- [2.9 The limits](model/limits.md)
- [2.10 Editing: what carries over](model/editing.md)
- [2.11 The plan's boundary types](model/boundary-types.md)
- [The node interface](model/node-interface.md)
- [A worked example: the diamond](model/diamond.md)
- [Types and symbols](model/correspondence.md)

# Requirements

- [3. The crates and their layering](requirements/crates.md)
- [4.1 Nodes, wires and summing](requirements/nodes-wires.md)
- [4.2 Timing and delay lines](requirements/timing-lines.md)
- [4.3 The compiler](requirements/compiler.md)
- [4.4 The verifier](requirements/verifier.md)
- [4.5 The pool](requirements/pool.md)
- [4.6 The node contract](requirements/node-contract.md)
- [4.7 The audio thread](requirements/audio-thread.md)
- [4.8 Event rates and the event memory](requirements/event-rates.md)

# The Graph

- [5. The `Graph`](graph/overview.md)
  - [5.1 Edits](graph/edits.md)
  - [5.2 The memory limit](graph/memory-limit.md)
  - [5.3 Commit, swap and reuse](graph/commit.md)
  - [5.4 Work, notices and replacement](graph/beyond-a-commit.md)

# The renderer

- [6.1 The link](renderer/link.md)
- [6.2 The instance](renderer/instance.md)
- [6.3 One block](renderer/block.md)
- [6.4 Delay lines](renderer/delay-lines.md)
- [6.5 Exclusion of a processor](renderer/exclusion.md)
- [6.6 Filled outputs, and nodes that write every frame](renderer/nan-fill.md)
- [6.7 Failure, losses and readings](renderer/failure.md)
- [6.8 Determinism](renderer/determinism.md)
- [6.9 Panics and logs on the audio thread](renderer/panics-logs.md)

# Appendices

- [A. Conformance](appendix/conformance.md)
- [B. References](appendix/references.md)
