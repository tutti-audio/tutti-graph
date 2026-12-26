# 1.2 Conventions

<a id="s1-2"></a>

This page says how to read a rule: which words bind, how items are numbered and what a *Test* line promises.

"Shall", "shall not", "should" and "may" are used as in BCP 14 (RFC 2119, RFC 8174). Items are numbered so other
documents can cite them: definitions D, requirements R, theorems T, renderer obligations X and open issues O.

A number is never reused or renumbered; a retired item stays in place marked "retired: why". A new item takes the next
number after the highest of its kind. The ids are HTML anchors, so a requirement is linked as
`requirements/node-contract.html#r41`.

Each requirement has an anchor (`#r41` for [R41](../requirements/node-contract.md#r41)) and ends with a `Test` line: the
tests that show it, by name and crate, or "untested" with the reason.

A test pins an analytic figure, a spec value or an invariant; it never compares one render with another render of the
same code or with a digest of the graph's own output, and it can fail. A statement marked *figure* is a measurement; no
requirement depends on it.
