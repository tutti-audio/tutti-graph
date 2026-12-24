#![doc = include_str!("../README.md")]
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
