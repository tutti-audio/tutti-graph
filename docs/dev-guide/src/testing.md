# How to test

A requirement of the [Reference](../../reference/src/README.md) is shown by a test, and its *Test* line names it. This chapter
gives the rules a test follows and the commands that run each kind.

## The rules

- **A test pins an analytic figure, a spec value or an invariant.** It never compares one render with another render of the same
  code, and never with a digest of the graph's own output. The figures of the diamond ([a worked example](../../reference/src/model/diamond.md))
  are the model for a hand-computed oracle.
- **A test must be able to fail, and a deliberate break proves it.** Before a test is kept, break the code it covers
  (flip a comparison, drop a fence, delete the check) and see the test fail; restore the code.

  A test that cannot fail, because it is always true, asserts only that nothing panicked, or compares a value with the
  function that computed it, is deleted.
- **A test never asserts wall-clock time.** A timing rule is a value whose methods take the clock, and its test passes
  constructed instants (the pool's `StepClock`). A real-time limit in a test only guards a hang: generous, asserting completion,
  never speed. Speed is a bench.
- **Never weaken a test to make it pass.** Fix the bug, or report the failure and its cause.
- **A test is deterministic.** A randomised test uses a fixed seed and an inline generator, and depends on nothing outside its
  own construction.
- **A guarantee a doc or a rule states has a test that fails when the code stops giving it.** A requirement with no test says
  why in its *Test* line, and `docs/check-tests.sh` checks that every test a *Test* line names exists.

## Running the suites

```text
cargo nextest run --workspace                 # nextest isolates each test
cargo test --workspace --doc                  # nextest does not run doctests
cargo clippy --workspace --all-targets
bash docs/check-tests.sh                      # every test the reference names exists
bash docs/check-readers.sh                    # no reader of a published cell that names no cell
```

## The allocation gate

A render on the audio thread allocates and frees nothing ([R1](../../reference/src/introduction/minimality.md#r1),
[R34](../../reference/src/requirements/audio-thread.md#r34)). The renderer's integration tests share one binary
(`crates/tutti-graph-render/tests/render`) that installs `AllocGate` as the global allocator, so an allocation or a free
inside an `assert_no_alloc` closure aborts the test.

`AllocGate` (`crates/tutti-graph-node/tests/support/alloc_gate.rs`) is `assert_no_alloc`'s `AllocDisabler`, which lets a
panicking thread allocate: a panic under the gate then fails the test with its message, where a refusal during libtest's
panic hook can hang it. The graph tests of `tutti-graph` and the node crate's `tests/realtime` install it too.

The pool and the memory crate (each in `tests/realtime`) install an allocator that counts the allocations and frees of
the threads that opted in while a window is open. A test that renders gates the call; a render prepared `Offline` may
block and allocate.

## Loom

A lock-free or `unsafe` structure has a loom model that runs the shipped code: the pool's counter protocol, ready queue and
exclusive cell, the memory's claim table, and the replacement of a sound under ringing notes in
`tutti-graph-controls`. The models run under `--cfg loom`, which changes what the lints see:

```text
cargo --config 'build.rustflags=["--cfg=loom"]' test -p tutti-graph-pool --release --tests
cargo --config 'build.rustflags=["--cfg=loom"]' test -p tutti-graph-memory --release --tests
cargo --config 'build.rustflags=["--cfg=loom"]' test -p tutti-graph-controls --release --tests
```

Use `cargo test`, not nextest, which does not take the cfg from a `--config` before its subcommand. A model must fail when the
fence or ordering it relies on is weakened: the *Test* line of [R91](../../reference/src/requirements/pool.md#r91) says which weakening each model catches. CI runs the models
with `LOOM_MAX_PREEMPTIONS=3`.

## Benches

The benches are under `crates/tutti-graph/benches` (`render`, `commit`, `adopt`), built on criterion with the settings of
`benches/rig`. They measure speed, which no test asserts. Save a baseline before a change and compare after it:

```text
cargo bench -p tutti-graph -- --save-baseline before
# change the code
cargo bench -p tutti-graph -- --baseline before
```

A change that regresses a bench past criterion's noise threshold is explained in its pull request, or fixed.

## Where a test goes

An area's integration tests share one binary (`tests/<area>/main.rs`, one `mod` per file); a file is its own binary only for a
different allocator, `harness = false` or `cfg(loom)`. A test finds nothing outside its crate through a relative path.
