# What is not proven, and the deferred items

<a id="s8"></a>

This page lists what you cannot rely on the tests or the verifier to catch, so that you check it yourself in review.

For example, a compiler change that stops joining two nodes into one task stays correct and only gets slower. `Plan::verify`
does not notice; the compiler's own tests must.

## Not proven

- The compiler's choices: that chains are maximal, that the task edges are reduced, that the priorities are b-levels,
  that the placement uses the least memory, that a shared delay is at the end of its feeder's task. The verifier does not
  check them ([the five checks](../../reference/src/model/checks.md)); the compiler's tests and the board measure them.
- The audio ring `ℓ + μ` and the event line `κ · (⌈ℓ/μ⌉ + 1)`: a plan holds for any `μ`, so no check names them; the renderer derives them ([R145](../../reference/src/requirements/compiler.md#r145)).
- The refusal `CompileError::Verify` at a commit itself ([R111](../../reference/src/graph/memory-limit.md#r111)): a test would need a seam that makes the compiler wrong.
- The requirements that are rules on the crate split, the manifests or node authors, and that no public API shows:
  [R19](../../reference/src/requirements/crates.md#r19), [R21](../../reference/src/requirements/crates.md#r21), [R23](../../reference/src/requirements/crates.md#r23), [R37](../../reference/src/requirements/audio-thread.md#r37), [R43](../../reference/src/requirements/node-contract.md#r43), [R59](../../reference/src/requirements/nodes-wires.md#r59), [R100](../../reference/src/graph/memory-limit.md#r100), [R136](../../reference/src/renderer/panics-logs.md#r136), [R137](../../reference/src/renderer/panics-logs.md#r137) and [R148](../../reference/src/renderer/instance.md#r148) are checked by construction, by the lint gate or in review.
- [T10](../../reference/src/requirements/compiler.md#t10) is the literature's bound; no simulator of makespan exists.
- Reading a delay across grown rings walks the chain of older rings by recursion, whose depth is the number of grows inside
  one handover; [R35](../../reference/src/requirements/audio-thread.md#r35) asks for a bound fixed when the instance is built.

## Deferred

1. The weights: the smoothing window (the `Graph` ranks by each node's last call time), the weight of a node never
   measured once it has one, and a sampling rule if timing every block proves too dear.
2. The `Instance` build: the order in which tables are filled and the record layout of the operations are an implementation
   detail the code states.
4. The spin budget follows the driver (O26): the budget is fixed when the pool is built and the session builds a new pool on
   a change of device, rate or buffer size; its figures are set by a benchmark.
