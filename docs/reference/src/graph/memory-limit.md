# 5.2 The memory limit

<a id="s5-2"></a>

This page answers when the graph runs out of its memory limit and what happens then. A `commit` that does not fit is refused,
and the plan that is playing goes on.

<a id="r100"></a>**R100.** No plan holds a limit. The largest block is `RenderConfig::max_block`, the one `μ`,
which the renderer and the `Graph` read; `compile` and `Plan::verify` take none ([R145](../requirements/compiler.md#r145)). The graph's one memory ([D77](memory-limit.md#d77)) has an
optional `memory_limit`, set on the builder, and no default cap.

*Test:* none; by construction (types: `compile`'s signature, `Plan`'s fields).


<a id="r101"></a>**R101.** The graph shall check no limit at an edit: `Topology::connect` keeps only its structural checks (ports, channel maps,
cycles), and `Graph::connect` adds none, so a graph past the memory limit is still a graph.

*Test* (`tutti-graph`): `a_commit_the_memory_limit_cannot_place_is_refused_by_name_and_the_running_plan_stays`.

<a id="r102"></a>**R102.** A commit shall place its instance in the memory with `allocate_all`, all or none, under the
limit.

A commit the memory cannot place within it is refused as `CommitError::Build(BuildError::Alloc(AllocError::NoRoom { ..
}))`: nothing of the memory is taken, no line changes, nothing is sent, the running plan renders on, and the edits wait.

The limit counts what is allocated, the running instance included, so it is exact in bytes and guesses nothing about a
graph before it is placed.

*Test* (`tutti-graph`): `a_commit_the_memory_limit_cannot_place_is_refused_by_name_and_the_running_plan_stays`.

<a id="r103"></a>**R103.** Removal shall never be refused: `disconnect` and `remove` always succeed for what the graph
has, even though removing a wire can raise what the graph takes ([D58](../model/timing.md#d58)).

Example (mono, `μ = 128`): node 2 arrives through a path of 500 frames and meets a path of 600 at node 4, so its wire
waits 100 frames and takes `100 + 128 = 228` samples; removing the wire into node 2 makes it arrive at 0, its wire waits
600 and takes 728 samples.

Such a removal is refused, if at all, at the commit that would place it ([R102](memory-limit.md#r102)), and the edit
that brings the graph back under the limit commits.

*Test*
- (`spec`): `removing_a_wire_can_raise_the_slack_of_another_wire`;
- (`tutti-graph`):
  `removing_a_wire_that_raises_a_wait_past_the_limit_is_refused_at_the_commit_and_the_wire_back_commits`;
- `a_commit_the_memory_limit_cannot_place_is_refused_by_name_and_the_running_plan_stays` (the removal that follows
  commits).

<a id="r104"></a>**R104.** *Retired:* an event sum has no ceiling. Its rate is the sum of its sources' rates ([D72](../model/delay-lines.md#d72)) and its size that many slots, so
there is nothing to refuse by name at `connect` or at commit but the memory ([R141](../requirements/event-rates.md#r141)).

<a id="r111"></a>**R111.** `Plan::verify` shall run at every commit, in release builds too, because a compiler bug must become a refusal with
a named error, not a wrong sound and not a panic: a refused draft is `CommitError::Compile(CompileError::Verify(VerifyError))`, the running
plan stays and the edits wait for the next commit.

*Test:* untested by design, with no test-only seam to make the compiler wrong: the verifier's own tests ([3.3](../../../dev-guide/src/crates/errors.md#s3-3)) and
`legal_edit_sequences_commit_a_plan_that_renders_the_figure_or_refuse_by_name_and_never_panic` (`tutti-graph`) cover it.

<a id="d77"></a>**D77 One memory that grows.** The renderer's memory is one `tutti_graph_memory::Memory`: a growable set
of `Arena`s, with each allocation inside one of them, as gpu-allocator manages its blocks.

The graph allocates and frees in it on the control side, with `&mut`; a plan's values are a `SharedBuffer` cut at the
values' boundaries, a delay ring or an event list a `Buffer` owned by one operation, and a commit takes its ranges with
`allocate_all` or none.

It grows as a `Vec` does: a commit that needs room the arenas lack adds an arena, on the control side and before the
plan is sent, at least as large as all the others together; the renderer only follows the ranges a plan names, so it
never allocates and never sees growth.

An arena nothing points into is freed by `reclaim`. With a `memory_limit` set, the memory never grows past it: a commit
the memory cannot place within it is refused by name (`CommitError::Build(BuildError::Alloc(NoRoom))`) and the running
plan stays ([R102](memory-limit.md#r102)).

`connect` checks no limit: what a graph takes is known exactly only once it is placed, and the running instance still
holds its memory while the next is built. With no limit, a commit is refused only when the system will not allocate.
