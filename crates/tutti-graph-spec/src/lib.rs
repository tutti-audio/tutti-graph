#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod graph;
mod plan;
mod program;
mod signal;
mod stages;
mod verify;
mod weights;
mod wire;

pub use graph::{EditError, Graph, MAX_LATENCY};
pub use plan::{BufferId, Buffers, Draft, Plan};
pub use program::{
    Delay, DelaySite, Operation, OperationId, PortValues, Process, Program, Sum, Task, TaskId,
    ValueId,
};
pub use signal::{AudioSignal, EventSignal, Signal, SignalKind};
pub use stages::{Stages, StagesError};
pub use verify::VerifyError;
pub use weights::Weights;
pub use wire::{NodeKey, Port, Wire};
