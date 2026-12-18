#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod graph;
mod key;
mod plan;
mod program;
mod slots;
mod verify;
mod weights;

pub use graph::{EditError, MAX_LATENCY, PortRef, Spec};
pub use key::{AnyWire, AudioWire, EventWire, NodeKey, Port, Wire};
pub use plan::Plan;
pub use program::{
    Align, Audio, AudioDelayKey, Bindings, BufferId, Delay, DelayId, Event, Input, Join, Kind,
    NodeIndex, Op, Process, Program, Tables, Task, ValueId, ValueKind, Values,
};
pub use slots::{Arena, Slots};
pub use tutti_graph_pool::{Schedule, ScheduleError, TaskId};
pub use verify::{OpAt, ValueRef, VerifiedPlan, VerifyError};
pub use weights::Weights;
