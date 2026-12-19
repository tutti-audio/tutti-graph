#![doc = include_str!("../README.md")]
#![cfg_attr(docsrs, feature(doc_cfg))]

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
