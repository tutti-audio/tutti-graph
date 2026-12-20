# Introduction

The tutti graph runs a directed acyclic graph of audio processors, a block at a time, and lets a control thread change it
while it runs. This reference specifies the graph and nothing around it. A session, a device layer, a plugin host, an undo
store and a file format are outside it.

Every item has a stable id, an HTML anchor: definitions are `D`, requirements `R`, theorems `T`, renderer obligations `X`, checks
`V`. A requirement states its rule and ends with a *Test* line that names the tests, by crate and name, that show it.
The [conformance appendix](../appendix/conformance.md) lists them all, and `docs/check-tests.sh` checks that each name exists.

The sections of this chapter: [purpose](purpose.md), [conventions](conventions.md), [the minimality principle](minimality.md),
[vocabulary](vocabulary.md), [notation](notation.md) and [the boundary](boundary.md) between the session, the graph and a node.
