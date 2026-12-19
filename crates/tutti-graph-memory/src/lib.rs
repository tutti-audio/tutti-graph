#![doc = include_str!("../README.md")]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod arena;
mod block;
mod buffer;
mod claims;
mod shared;
mod sync;

pub use arena::{AllocError, Allocation, Arena, CapacityError, MAX_ALLOCATIONS, UNIT};
pub use buffer::Buffer;
pub use shared::{BorrowError, BorrowMutError, Ref, RefMut, SharedBuffer};
