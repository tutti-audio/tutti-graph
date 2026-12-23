# tutti-graph-memory

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-graph/blob/main/Cargo.toml)

Zeroed memory for real-time use. An `Arena` takes its memory once, zeroed, and never grows:
`Arena::allocate` hands out an `Allocation`, a range of it, or refuses by name. A `Memory` is a set
of arenas that grows as a `Vec` does, adding an arena when none has room, under an optional limit. A range becomes a typed `Buffer`, which its owner reads and writes like a `Box<[T]>`, or a
`SharedBuffer`, which threads borrow by range at run time the way an `AtomicRefCell` borrows a
whole value. The crate knows nothing of what the memory holds.

```rust
use std::alloc::Layout;
use tutti_graph_memory::Arena;

let mut arena = Arena::with_capacity(1 << 20).unwrap();
let allocation = arena.allocate(Layout::array::<f32>(256).unwrap()).unwrap();

// A buffer of fresh memory reads as zeros.
let mut buffer = allocation.into_buffer::<f32>(256).unwrap();
assert!(buffer.as_slice().iter().all(|&x| x == 0.0));
buffer.as_mut_slice()[0] = 1.0;

// Shared, it is borrowed by region, a range resolved once: two regions that do not meet are
// borrowed at once.
let shared = buffer.into_shared([0, 128, 256]);
let (low, high) = (shared.region(0..128), shared.region(128..256));
let mut low = shared.borrow_mut(&low);
let high = shared.borrow(&high);
low[1] = high[0];
drop((low, high));

// Freeing takes the allocation back by move: a range is freed once.
arena.free(shared.into_buffer().into_allocation()).unwrap();
assert_eq!(arena.allocated(), 0);
```

A `Memory` starts with nothing and grows on the thread that allocates:

```rust
use std::alloc::Layout;
use tutti_graph_memory::Memory;

let mut memory = Memory::new();
memory.set_limit(Some(1 << 20));
let range = memory.allocate(Layout::array::<f32>(256).unwrap()).unwrap();
assert_eq!(memory.arena_count(), 1);

// Past the limit, an allocation is refused and nothing grows.
assert!(memory.allocate(Layout::array::<u8>(2 << 20).unwrap()).is_err());
memory.free(range).unwrap();
memory.shrink_to_fit();
assert_eq!(memory.capacity(), 0);
```

## Properties

1. **An arena's capacity is fixed.** `Arena::with_capacity` takes its memory once, zeroed, and it never grows.
   The capacity is whole `UNIT`s of 64 bytes, at most `u32::MAX` of them.
2. **Allocation refuses by name.** `Arena::allocate` never grows, waits or panics when
   it cannot give a range: it returns an `AllocError` that says why (no free range found, with the
   longest it can give; `MAX_ALLOCATIONS` live; an alignment past a unit). It finds a range in
   constant time, by size bins, and can always give one up to `Arena::largest_free`; it then zeroes
   the part of the range that was used before, in time linear in its length.
   `Arena::allocate_all` gives every range asked for or none, and leaves the arena as it found it
   when it refuses.
3. **A range is freed once, by move.** An `Allocation` is neither `Copy` nor `Clone`, and
   `Arena::free` takes it by value. An allocation that is dropped instead keeps its range
   taken: it is never freed twice and never freed where its arena is not.
4. **Fresh memory reads as zeros.** A range is zeroed before it is handed out again, and a
   `Buffer` made from an allocation that another buffer used is zeroed first, so a value of one
   type is never read as another.
5. **Typed views are sound.** A buffer holds a `T: Zeroable + Copy`, so memory of zeros is a value
   and nothing is dropped. Every range starts on a `UNIT`, and a `T` aligned past a unit is
   refused when the program compiles.
6. **An owner reads and writes without checks.** A `Buffer` is one range with one owner:
   `Buffer::as_slice` and `Buffer::as_mut_slice` cost what a slice costs.
7. **Shared ranges are borrowed at run time, without waiting.** A `SharedBuffer` is cut at the
   boundaries it is given; `SharedBuffer::region` resolves a range once to a `Region`, the range
   and the pieces it meets, and a borrow of the region takes every one of them and searches
   nothing. A region has any number of shared borrows or one mutable borrow. A borrow that meets a conflicting one panics by name, as
   `RefCell` does, or is refused by `SharedBuffer::try_borrow` and `SharedBuffer::try_borrow_mut`.
   A borrow is also refused while another borrow of a piece it meets is being refused and gives
   back what it took, so a program whose borrows never conflict sees no refusal. Borrowing never
   waits for another borrow to end and never allocates: a mutable borrow takes one atomic step for
   each piece its region meets, and a shared one retries its step for a piece only while other
   shared borrows of that piece change it at the same time. Giving a borrow up publishes its writes
   (`Release`) to the next borrow of the region (`Acquire`).
8. **Readings.** `Arena::capacity`, `Arena::allocated` and
   `Arena::largest_free` say how much there is, how much is taken, and the longest
   range `Arena::allocate` can give now; `Memory` has the same three, over all its arenas, and
   `Memory::arena_count`.
9. **A memory grows as a `Vec` does.** `Memory::new` holds no arena; `Memory::with_capacity` and
   `Memory::try_reserve_range` add one up front. `Memory::allocate` takes the first arena with room, in
   the order they were added; with none, it adds an arena at least as large as all the others
   together and at least as large as the range needs, so a memory of `n` bytes holds about
   `log2(n)` arenas; the new arena is clipped to the room under the limit and to `u32::MAX` units,
   and falls back to the range's size when the global allocator refuses the larger one. A limit set with `Memory::set_limit` caps the capacity: an allocation that
   would grow past it is refused with `AllocError::NoRoom` and nothing grows. An empty arena is
   given back only by `Memory::shrink_to` or `Memory::shrink_to_fit`. Growing allocates from the
   global allocator, on the thread that allocates.

## Threads

Allocating and freeing take `&mut Arena` or `&mut Memory`: one thread does them. A memory's growth
allocates from the global allocator, so a real-time thread does not allocate from a `Memory`. A `Buffer` is `Send` and `Sync`
when `T` is, as a `Box<[T]>` is. A `SharedBuffer` is `Sync` when `T` is `Send` and `Sync`, as an
`AtomicRefCell` is, so the threads that borrow it share a reference. The memory is freed when the
arena and every allocation and buffer over it are gone: whoever drops the last one frees it, so a
real-time thread hands its buffers back rather than dropping the last one.

The claim table under `SharedBuffer` has loom models that run the shipped code: two mutable
borrows of ranges that meet, or a shared and a mutable one, are never granted together, and a
borrow that follows another's end sees all of its writes. Run them with
`cargo --config 'build.rustflags=["--cfg=loom"]' test -p tutti-graph-memory --release --lib`.

## Dependencies

[`bytemuck`](https://docs.rs/bytemuck) for `Zeroable`, [`offset-allocator`](https://docs.rs/offset-allocator)
for which ranges are free, and [`thiserror`](https://docs.rs/thiserror) for the errors. The crate's
`unsafe` is the memory itself, the typed views over it and the borrows of a shared buffer; each block
states its contract.

## Specification and guide

The rules this crate follows are in [The tutti-graph Reference](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/README.md): [5.2 The memory limit](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/graph/memory-limit.md). How it is built and tested is in [The Contributor Guide](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/README.md): [`tutti-graph-memory`](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/crates/memory.md), [How to test](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/testing.md).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the
work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.
