# The tutti-graph Reference

This book says exactly what tutti-graph does. Open it when the API documentation leaves a question open: in what order
two wires are summed, what carries over when you edit a playing graph, or when a `commit` is refused.

The graph is a set of *nodes* (processors of audio) joined by *wires*, with no cycle. An audio thread runs it a *block*
(a short run of samples) at a time, while another thread edits it.

The book states what the library shall do, and each rule names the tests that show it. It plays the part the Rust
Reference plays for the language.

Start with the crate page of `tutti-graph` if you have not used the library. Then:

| To learn | Read |
|---|---|
| what a word means here | [Vocabulary](introduction/vocabulary.md) |
| how the whole thing works on one small graph | [A worked example: the diamond](model/diamond.md) |
| the definitions the rules are stated in | **The model** |
| the numbered rules (`R1`, `R2`, ...) | **Requirements** |
| what `Graph` does on your thread | **The Graph** |
| what `Renderer` does on the audio thread | **The renderer** |
| which test shows which rule | [Appendix A](appendix/conformance.md) |

How the crates are laid out, why the design is shaped as it is and how to test a change are in the
[Contributor Guide](../../dev-guide/src/README.md). The API of each crate is in its rustdoc.
