#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod bit_matrix;
mod disjoint_sets;
mod lifetime;
mod plan;
mod program;
mod rates;
mod signal;
mod taskgraph;
mod timing;
mod topology;
mod verify;
mod wire;

pub use bit_matrix::{BitMatrix, BitRow};
pub use disjoint_sets::DisjointSets;
pub use lifetime::{DrainingWire, GenerationRange, Lifetimes};
pub use plan::{Draft, Plan, Storage, ValueLayout};
pub use program::{
    Delay, DelayLine, DelayLines, GraphOutput, InPlace, Input, NodeCall, Operation, PortValues,
    Program, Sum, ValueCopy, ValueId, ValueSizes,
};
pub use rates::EventRates;
pub use signal::{AudioLineSource, AudioSignal, EventSignal, Signal, SignalKind};
pub use taskgraph::{OperationId, Priority, Task, TaskGraph, TaskGraphBuilder, TaskHandle, TaskId};
pub use timing::{Site, Timing};
pub use topology::{EditError, Topology};
pub use verify::{AnyLineSource, AnyValueId, Reading, VerifyError};
pub use wire::{NodeKey, Port, Wire};

// A topology and its plan are made on one thread and handed to others.
const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<Topology>();
    send_sync::<Draft>();
    send_sync::<Plan>();
    send_sync::<EditError>();
    send_sync::<VerifyError>();
};
