#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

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

pub use lifetime::{Lifetimes, RetiredWire, Sent};
pub use plan::{Arena, Draft, Plan, Storage};
pub use program::{
    Delay, DelayLine, DelayLines, Duplicate, GraphOutput, InPlace, Input, Operation, PortValues,
    Process, Program, Sum, ValueId, ValueSizes,
};
pub use rates::EventRates;
pub use signal::{AudioLineSource, AudioSignal, EventSignal, Signal, SignalKind};
pub use taskgraph::{OperationId, Placed, Priority, Task, TaskGraph, TaskGraphBuilder, TaskId};
pub use timing::{Site, Timing};
pub use topology::{EditError, Topology};
pub use verify::{AnyLineSource, AnyValueId, Reading, VerifyError};
pub use wire::{NodeKey, Port, Wire};
