# `tutti-graph-memory`

<a id="s3-5a"></a>

This crate hands out memory taken in advance, so that the audio thread never asks the system for any. Open this page before
you change how ranges are allocated or borrowed.

The renderer keeps every value and delay line of a graph in it.

A fixed arena of zeroed memory that knows no graph.

`Arena::with_capacity(bytes)` takes its memory once, zeroed, and never grows; `allocate(Layout)` gives an owned
`Allocation` or an `AllocError` that names why, `allocate_all` gives every range or none, and `free(allocation)` takes
one back by move, or gives it back in `ForeignAllocation` if another arena made it
([R149](../../../reference/src/renderer/failure.md#r149)).

A freed range is zeroed before it is handed out again.

An allocation becomes a `Buffer<T>` (one owner, like `Box<[T]>`; `into_buffer` gives the allocation back in
`BufferTooLong` when the values do not fit it) or, cut at boundaries, a `SharedBuffer<T>` that threads borrow by range
(`borrow`, `borrow_mut`, `try_borrow`, `try_borrow_mut`): a borrow never waits, and one that meets a conflicting borrow
panics or is refused, as `AtomicRefCell` does.

Its claim table has loom models. What each type guarantees is on its rustdoc page.

`Memory` ([D77](../../../reference/src/graph/memory-limit.md#d77)) is a growable set of `Arena`s:

- `Memory::new()` holds none; `with_capacity` and `try_reserve_range` add an arena up front.
- `allocate` and `allocate_all` take the first arena that gives the range. Past them, they add one at least as large as
  all the others together and at least the range's size bin, clipped to the optional limit (`set_limit`) and to
  `u32::MAX` units, falling back to the bin alone when the global allocator refuses the larger one.
- Past the limit the allocation is an `AllocError::NoRoom` and nothing grows.
- `free` takes a range back to its arena, and `owns` says whether one of its arenas made a range.
- `shrink_to` and `shrink_to_fit` give back empty arenas; `arena_count` reads how many there are.
