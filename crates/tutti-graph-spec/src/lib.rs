#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod graph;
mod kind;
mod plan;
mod program;
mod stages;
mod verify;
mod weights;
mod wire;

pub use graph::{EditError, Graph, MAX_LATENCY};
pub use kind::{Audio, Event, Kind, ValueKind};
pub use plan::{BufferId, Buffers, Draft, Plan};
pub use program::{
    Bindings, Delay, DelaySite, Op, OpId, Process, Program, Sum, Task, TaskId, ValueId,
};
pub use stages::{Stages, StagesError};
pub use verify::VerifyError;
pub use weights::Weights;
pub use wire::{NodeKey, Port, Wire};
