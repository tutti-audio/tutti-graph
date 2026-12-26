# tutti-graph-memory

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-graph/blob/main/Cargo.toml)
[![CI](https://github.com/tutti-audio/tutti-graph/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-graph/actions/workflows/ci.yml)

Set memory aside in advance, so that a real-time audio thread never has to ask the system for any.

- Take a block once, filled with zeros, and hand out ranges of it.
- Grow it block by block, up to a limit, where asking for memory is fine.
- Use a range as a slice of `f32` or any other plain type.
- Share one buffer between threads, each borrowing its own range.

Most programs depend on [`tutti-graph`](https://github.com/tutti-audio/tutti-graph/tree/main/crates/tutti-graph), which uses this crate for you.

## Example

```toml
[dependencies]
tutti-graph-memory = { git = "https://github.com/tutti-audio/tutti-graph" }
```

A buffer of 256 samples from a block of 1 MiB:

```rust
use std::alloc::Layout;
use tutti_graph_memory::Arena;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arena = Arena::with_capacity(1 << 20)?;
    let allocation = arena.allocate(Layout::array::<f32>(256)?)?;

    // Fresh memory reads as zeros.
    let mut buffer = allocation.into_buffer::<f32>(256)?;
    assert_eq!(buffer.as_slice(), [0.0; 256]);
    buffer.as_mut_slice()[0] = 1.0;

    arena.free(buffer.into_allocation())?;
    assert_eq!(arena.allocated(), 0);
    Ok(())
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-graph/blob/main/crates/tutti-graph-memory/src/lib.rs) says which type to use for what. Build it with `cargo doc --open -p tutti-graph-memory`.

It needs `std`, a target with 64-bit atomics and Rust 1.100 or later. The rules it follows are in [the memory limit](https://github.com/tutti-audio/tutti-graph/blob/main/docs/reference/src/graph/memory-limit.md) of The tutti-graph Reference, and [The Contributor Guide](https://github.com/tutti-audio/tutti-graph/blob/main/docs/dev-guide/src/crates/memory.md) says how it is built.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
