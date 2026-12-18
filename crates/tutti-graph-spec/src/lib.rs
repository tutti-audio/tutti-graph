#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod graph;
mod kind;
mod plan;
mod program;
mod slots;
mod verify;
mod weights;
mod wire;

pub use graph::{EditError, Graph, MAX_LATENCY, PortRef};
pub use kind::{Audio, Event, Kind, ValueKind};
pub use plan::Plan;
pub use program::{
    Align, AudioDelayKey, Bindings, BufferId, Delay, DelayId, Input, Join, NodeIndex, Op, Process,
    Program, Tables, Task, ValueId, Values,
};
pub use slots::{Arena, Slots};
pub use tutti_graph_pool::{Schedule, ScheduleError, TaskId};
pub use verify::{OpAt, ValueRef, VerifiedPlan, VerifyError};
pub use weights::Weights;
pub use wire::{AnyWire, AudioWire, EventWire, NodeKey, Port, Wire};
