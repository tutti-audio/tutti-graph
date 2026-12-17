//! The `tutti-graph-pool` integration tests: the pool's guarantees (SPEC 8.3 R90 and R91, 8.4 X1,
//! R33 and R98) on real threads. The threads are started by the tests' spawn handler, as the
//! session's executor starts them in an application; the pool starts none.

mod build;
mod determinism;
mod panics;
mod rig;
mod shutdown;
mod stages;
mod tasks;
