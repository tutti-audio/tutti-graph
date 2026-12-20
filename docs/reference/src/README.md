# The tutti-graph Reference

This is the normative specification of the tutti graph: a directed acyclic graph of audio processors that runs one block at a
time on the audio thread and that another thread edits while it runs. It plays the part the Rust Reference plays for the
language: it states what the library shall do, and each rule names the tests that show it.

- **Introduction** states the purpose, the conventions, the vocabulary and the boundary with the session and the nodes.
- **The model** defines the graph, the timing, the delay lines, the program, the plan and its five checks, with a worked example.
- **Requirements** are the numbered rules (`R1`, `R2`, ...) on the nodes, the compiler, the verifier, the pool and the audio thread.
- **The Graph** and **The renderer** state the control half and the audio half of a running graph.
- **Appendix A** is the table of requirements and their tests.

How the crates are laid out, why the design is shaped as it is, how it is tested and what is decided is in the
[Contributor Guide](../../dev-guide/src/README.md). The API of each crate is in its `//!` rustdoc.
