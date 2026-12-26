//! Memory that is set aside in advance, so that a real-time thread never has to ask for any.
//!
//! Asking the system for memory can take too long for audio. So this crate takes a large block
//! once, filled with zeros, and hands out ranges of it. A range is used as a slice of `f32` or any
//! other plain type.
//!
//! Most programs depend on [`tutti-graph`], which manages its memory with this crate for you. Use
//! it directly if you write your own graph renderer, or need buffers that threads share.
//!
//! [`tutti-graph`]: https://github.com/tutti-audio/tutti-graph/tree/main/crates/tutti-graph
//!
//! # Quick start
//!
//! Take an arena of 1 MiB, get a buffer of 256 samples from it, and give it back:
//!
//! ```
//! use std::alloc::Layout;
//! use tutti_graph_memory::Arena;
//!
//! let mut arena = Arena::with_capacity(1 << 20)?;
//! let allocation = arena.allocate(Layout::array::<f32>(256)?)?;
//!
//! // Fresh memory reads as zeros.
//! let mut buffer = allocation.into_buffer::<f32>(256)?;
//! assert_eq!(buffer.as_slice(), [0.0; 256]);
//! buffer.as_mut_slice()[0] = 1.0;
//!
//! arena.free(buffer.into_allocation())?;
//! assert_eq!(arena.allocated(), 0);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! An arena never grows. A [`Memory`] does, one arena at a time, up to a limit you choose:
//!
//! ```
//! use std::alloc::Layout;
//! use tutti_graph_memory::Memory;
//!
//! let mut memory = Memory::new();
//! memory.set_limit(Some(1 << 20));
//! let range = memory.allocate(Layout::array::<f32>(256)?)?;
//! assert_eq!(memory.arena_count(), 1);
//!
//! // Past the limit, the request is refused and nothing grows.
//! assert!(memory.allocate(Layout::array::<u8>(2 << 20)?).is_err());
//! # memory.free(range)?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Sharing a buffer between threads
//!
//! A [`SharedBuffer`] lets several threads use one buffer, each its own range. Which range is free
//! is checked while the program runs:
//!
//! ```
//! # use std::alloc::Layout;
//! # use tutti_graph_memory::Arena;
//! # let mut arena = Arena::with_capacity(1 << 20)?;
//! # let allocation = arena.allocate(Layout::array::<f32>(256)?)?;
//! # let buffer = allocation.into_buffer::<f32>(256)?;
//! // Cut at 128, so that each half can be borrowed by itself.
//! let shared = buffer.into_shared([128]);
//! let (low, high) = (shared.region(0..128), shared.region(128..256));
//!
//! // Two ranges that do not meet are borrowed at once.
//! let mut writing = shared.borrow_mut(&low);
//! let reading = shared.borrow(&high);
//! writing[1] = reading[0];
//!
//! // The range being written cannot be borrowed again.
//! assert!(shared.try_borrow(&low).is_err());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Which type do you need?
//!
//! - A fixed amount of memory: [`Arena`].
//! - Memory that grows as it is used: [`Memory`].
//! - A range for one owner, read and written like a `Box<[T]>`: [`Buffer`], made from an
//!   [`Allocation`].
//! - A buffer that threads use by range: [`SharedBuffer`], with [`Region`], [`Ref`] and [`RefMut`].
//!
//! # Threads
//!
//! Allocating and freeing take `&mut`, so one thread does them. A [`Memory`] may grow when it
//! allocates, which asks the system for memory, so a real-time thread does not allocate from one.
//!
//! The memory itself is freed when the arena and every allocation and buffer over it are dropped.
//! Whoever drops the last one frees it. So a real-time thread hands its buffers back instead of
//! dropping the last one.
//!
//! # Re-exports
//!
//! [`bytemuck`] is re-exported for its `Zeroable`, which the items of a buffer implement.
//!
//! # Crate features
//!
//! The crate has no features. It needs `std` and a target with 64-bit atomics.
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-graph-memory needs native 64-bit atomics: it numbers and shares a running \
     graph's buffers. There is no pure form of the graph: call the processors of \
     tutti-dsp on tutti-buffers views."
);

mod arena;
mod block;
mod buffer;
mod claims;
mod memory;
mod shared;
mod sync;

pub use arena::{
    AllocError, Allocation, Arena, BufferTooLong, CapacityError, ForeignAllocation,
    MAX_ALLOCATIONS, UNIT,
};
pub use buffer::Buffer;
pub use memory::Memory;
pub use shared::{BorrowError, BorrowMutError, Ref, RefMut, Region, SharedBuffer};

// The crates whose types and traits appear in the signatures above.
/// Its `Zeroable` is a bound of the items a buffer holds.
pub use bytemuck;

// A memory is built on the control side and its ranges are used on the audio thread and its
// workers.
const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<Arena>();
    send_sync::<Allocation>();
    send_sync::<Memory>();
    send_sync::<Buffer<f32>>();
    send_sync::<SharedBuffer<f32>>();
};

// The README's examples are compiled as tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
