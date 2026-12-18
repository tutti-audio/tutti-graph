#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]

mod key;
mod plan;
mod program;
mod slots;
mod spec;
mod verify;
mod weights;

pub use key::{AnyWire, AudioWire, EventWire, NodeKey, Port, Wire};
pub use plan::Plan;
pub use program::{
    Align, Audio, AudioDelayKey, Capacity, Delay, DelayId, Event, Input, Join, Kind, MAX_DELAY,
    NodeIndex, Op, Process, Program, RunId, Task, ValueId, ValueKind, Values,
};
pub use slots::{Arena, Slots};
pub use spec::{EditError, MAX_NODE_LATENCY, MapMismatch, PortRef, Spec};
pub use tutti_graph_pool::{Schedule, ScheduleError, TaskId};
pub use verify::{Check, OpAt, ValueRef, VerifiedPlan, VerifyError};
pub use weights::{Weight, Weights};
