#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod graph;
mod plan;
mod program;
mod rates;
mod signal;
mod taskgraph;
mod timing;
mod verify;
mod wire;

pub use graph::{EditError, Graph};
pub use plan::{Arena, Draft, Plan, Storage};
pub use program::{
    Delay, DelayLine, DelayLines, Duplicate, GraphOutput, InPlace, Input, Operation, PortValues,
    Process, Program, Sum, ValueId, ValueSizes,
};
pub use rates::EventRates;
pub use signal::{AudioLineSource, AudioSignal, EventSignal, Signal, SignalKind};
pub use taskgraph::{
    OperationId, Placed, Priority, Successors, Task, TaskGraph, TaskGraphBuilder, TaskId,
};
pub use timing::{Site, Timing};
pub use verify::{AnyLineSource, Reading, VerifyError};
pub use wire::{NodeKey, Port, Wire};
