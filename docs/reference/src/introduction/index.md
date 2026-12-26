# Introduction

This chapter answers what the book covers and how to read its rules. Read it before you cite one.

The tutti graph runs a directed acyclic graph of audio processors, a block at a time, and lets a control thread change it
while it runs. This reference specifies the graph and nothing around it. A session (the application layer that owns the
graph), a device layer, a plugin host, an undo store and a file format are outside it.

For example, a source wired into a gain and the gain wired to an output is a graph of three vertices and two wires. The
rules say what each block of it computes, and what happens when a wire is added while it plays.

## How items are numbered

Every item has a stable id, which is also an HTML anchor:

| Prefix | Item |
|---|---|
| `D` | a definition |
| `R` | a requirement |
| `T` | a theorem |
| `X` | an obligation of the renderer |
| `V` | a check of the verifier |

A requirement states its rule and ends with a *Test* line that names the tests, by crate and name, that show it. The
[conformance appendix](../appendix/conformance.md) lists them all, and `docs/check-tests.sh` checks that each name exists.

## In this chapter

- [Purpose](purpose.md): what the graph is for.
- [Conventions](conventions.md): what "shall" means, and how tests are named.
- [The minimality principle](minimality.md): what belongs in the graph at all.
- [Vocabulary](vocabulary.md): one meaning per word.
- [Notation](notation.md): the symbols.
- [The boundary](boundary.md): who does what between the session, the graph and a node.
